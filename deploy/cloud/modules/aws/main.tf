# One EC2 host that can run KVM guests, in its own VPC. No credentials are read or stored by this module.

module "common" {
  source = "../common"

  cloud                = "aws"
  name                 = var.name
  root_volume_gb       = var.root_volume_gb
  ssh_allowed_cidrs    = var.ssh_allowed_cidrs
  studio_allowed_cidrs = var.studio_allowed_cidrs
  studio_port          = var.studio_port
  fluxvm_version       = var.fluxvm_version
  enable_k3s_kairon    = var.enable_k3s_kairon
  enable_veyron        = var.enable_veyron
  kairon_version       = var.kairon_version
  veyron_version       = var.veyron_version
  extra_tags           = var.extra_tags
}

# Ubuntu 24.04 LTS (noble), x86_64, official Canonical account.
data "aws_ami" "ubuntu" {
  most_recent = true
  owners      = ["099720109477"]

  filter {
    name   = "name"
    values = ["ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-amd64-server-*"]
  }
  filter {
    name   = "virtualization-type"
    values = ["hvm"]
  }
}

resource "aws_vpc" "this" {
  cidr_block           = var.vpc_cidr
  enable_dns_hostnames = true
  tags                 = merge(module.common.tags, { Name = "${var.name}-vpc" })
}

resource "aws_internet_gateway" "this" {
  vpc_id = aws_vpc.this.id
  tags   = merge(module.common.tags, { Name = "${var.name}-igw" })
}

resource "aws_subnet" "this" {
  vpc_id            = aws_vpc.this.id
  cidr_block        = var.subnet_cidr
  availability_zone = var.availability_zone
  # The instance gets an Elastic IP below; the subnet does not hand out public IPs by itself.
  map_public_ip_on_launch = false
  tags                    = merge(module.common.tags, { Name = "${var.name}-subnet" })
}

resource "aws_route_table" "this" {
  vpc_id = aws_vpc.this.id
  tags   = merge(module.common.tags, { Name = "${var.name}-rt" })

  route {
    cidr_block = "0.0.0.0/0"
    gateway_id = aws_internet_gateway.this.id
  }
}

resource "aws_route_table_association" "this" {
  subnet_id      = aws_subnet.this.id
  route_table_id = aws_route_table.this.id
}

# Default-deny: no ingress rule exists unless a CIDR list is non-empty.
resource "aws_security_group" "this" {
  name_prefix = "${var.name}-"
  description = "Zyvor host: SSH and Studio only from allow-listed CIDRs"
  vpc_id      = aws_vpc.this.id
  tags        = merge(module.common.tags, { Name = "${var.name}-sg" })

  lifecycle {
    create_before_destroy = true
  }
}

resource "aws_vpc_security_group_ingress_rule" "ssh" {
  for_each          = toset(var.ssh_allowed_cidrs)
  security_group_id = aws_security_group.this.id
  description       = "SSH"
  ip_protocol       = "tcp"
  from_port         = 22
  to_port           = 22
  cidr_ipv4         = each.value
  tags              = module.common.tags
}

resource "aws_vpc_security_group_ingress_rule" "studio" {
  for_each          = toset(var.studio_allowed_cidrs)
  security_group_id = aws_security_group.this.id
  description       = "Studio/console HTTPS"
  ip_protocol       = "tcp"
  from_port         = var.studio_port
  to_port           = var.studio_port
  cidr_ipv4         = each.value
  tags              = module.common.tags
}

# Egress is open: the host pulls packages, k3s, images and releases from the internet.
resource "aws_vpc_security_group_egress_rule" "all" {
  security_group_id = aws_security_group.this.id
  description       = "All outbound"
  ip_protocol       = "-1"
  cidr_ipv4         = "0.0.0.0/0"
  tags              = module.common.tags
}

resource "aws_key_pair" "this" {
  key_name_prefix = "${var.name}-"
  public_key      = var.ssh_public_key
  tags            = module.common.tags
}

resource "aws_instance" "this" {
  ami                    = data.aws_ami.ubuntu.id
  instance_type          = var.instance_type
  subnet_id              = aws_subnet.this.id
  vpc_security_group_ids = [aws_security_group.this.id]
  key_name               = aws_key_pair.this.key_name
  user_data              = module.common.user_data

  # Nested virtualisation on virtual instances (not needed on .metal). VERIFY the supported families.
  dynamic "cpu_options" {
    for_each = var.nested_virtualization ? [1] : []
    content {
      nested_virtualization = "enabled"
    }
  }

  # IMDSv2 only.
  metadata_options {
    http_tokens                 = "required"
    http_endpoint               = "enabled"
    http_put_response_hop_limit = 1
  }

  root_block_device {
    volume_type           = "gp3"
    volume_size           = var.root_volume_gb
    encrypted             = true
    delete_on_termination = true
    tags                  = module.common.tags
  }

  tags = merge(module.common.tags, { Name = var.name })

  lifecycle {
    precondition {
      condition     = !(endswith(var.instance_type, ".metal") && var.nested_virtualization)
      error_message = "A .metal instance type already exposes /dev/kvm: set nested_virtualization = false."
    }
    ignore_changes = [ami]
  }
}

resource "aws_eip" "this" {
  domain     = "vpc"
  instance   = aws_instance.this.id
  tags       = merge(module.common.tags, { Name = "${var.name}-eip" })
  depends_on = [aws_internet_gateway.this]
}
