module "zyvor" {
  source = "../../modules/aws"

  name                  = "zyvor"
  ssh_public_key        = var.ssh_public_key
  ssh_allowed_cidrs     = var.ssh_allowed_cidrs
  studio_allowed_cidrs  = var.studio_allowed_cidrs
  enable_k3s_kairon     = var.enable_k3s_kairon
  enable_veyron         = var.enable_veyron
  instance_type         = var.instance_type
  nested_virtualization = var.nested_virtualization
}
