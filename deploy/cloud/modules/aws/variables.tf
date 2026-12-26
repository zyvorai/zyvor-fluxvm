variable "name" {
  description = "Name prefix for every resource."
  type        = string
  default     = "zyvor"
}

variable "instance_type" {
  description = <<-EOT
    EC2 instance type. COST WARNING: nested-virtualisation classes are expensive (a .metal type is roughly 4 USD/hour or
    more, check current pricing). Default m8i.xlarge: Intel 8th generation, where AWS documents nested virtualisation on
    virtual (non-metal) instances (VERIFY in the EC2 user guide for your region and type). Older families such as m5/c5
    need the .metal size (c5.metal, m5.metal); then set nested_virtualization = false. x86_64 only. Destroy when unused.
  EOT
  type        = string
  default     = "m8i.xlarge"

  validation {
    condition     = can(regex("^[a-z][a-z0-9-]*\\.[a-z0-9]+$", var.instance_type))
    error_message = "instance_type must look like m8i.xlarge or c5.metal."
  }
}

variable "nested_virtualization" {
  description = "Set cpu_options.nested_virtualization = enabled. true for supported virtual instance types, false for .metal (which already has /dev/kvm). VERIFY support for your instance type."
  type        = bool
  default     = true
}

variable "root_volume_gb" {
  description = "Root volume size in GB (minimum 100)."
  type        = number
  default     = 100

  validation {
    condition     = var.root_volume_gb >= 100
    error_message = "root_volume_gb must be at least 100."
  }
}

variable "vpc_cidr" {
  type    = string
  default = "10.42.0.0/16"
}

variable "subnet_cidr" {
  type    = string
  default = "10.42.1.0/24"
}

variable "availability_zone" {
  description = "AZ for the subnet (null = AWS chooses; pick one where the instance type is offered)."
  type        = string
  default     = null
}

variable "ssh_public_key" {
  description = "SSH public key (one line). A PUBLIC key; never put a private key here."
  type        = string

  validation {
    condition     = can(regex("^(ssh-(ed25519|rsa)|ecdsa-sha2-nistp[0-9]+) ", var.ssh_public_key))
    error_message = "ssh_public_key must be an OpenSSH public key line (ssh-ed25519 ..., ssh-rsa ...)."
  }
}

variable "ssh_allowed_cidrs" {
  description = "CIDRs allowed to SSH. Default empty = closed. World-open is refused."
  type        = list(string)
  default     = []
}

variable "studio_allowed_cidrs" {
  description = "CIDRs allowed to the Studio/console HTTPS port. Default empty = closed (use an ssh tunnel)."
  type        = list(string)
  default     = []
}

variable "studio_port" {
  description = "443 or 9443."
  type        = number
  default     = 9443
}

variable "fluxvm_version" {
  type    = string
  default = "0.4.37"
}

variable "enable_k3s_kairon" {
  type    = bool
  default = false
}

variable "enable_veyron" {
  type    = bool
  default = false
}

variable "kairon_version" {
  type    = string
  default = "v0.10.14"
}

variable "veyron_version" {
  type    = string
  default = "0.7.1"
}

variable "extra_tags" {
  type    = map(string)
  default = {}
}
