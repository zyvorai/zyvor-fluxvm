module "zyvor" {
  source = "../../modules/gcp"

  name                 = "zyvor"
  ssh_public_key       = var.ssh_public_key
  ssh_allowed_cidrs    = var.ssh_allowed_cidrs
  studio_allowed_cidrs = var.studio_allowed_cidrs
  enable_k3s_kairon    = var.enable_k3s_kairon
  enable_veyron        = var.enable_veyron
  project_id           = var.project_id
  region               = var.region
  zone                 = var.zone
  machine_type         = var.machine_type
}
