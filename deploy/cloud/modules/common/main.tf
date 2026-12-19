# Shared logic for the cloud modules: validation, naming, tags and the cloud-init user-data. No cloud resources here.

locals {
  tags = merge(var.extra_tags, {
    app          = "zyvor"
    "managed-by" = "opentofu"
  })

  # GCP labels cannot contain upper case or start with a digit; lower-case copy for label-style clouds.
  labels = { for k, v in local.tags : lower(k) => lower(v) }

  studio_open = length(var.studio_allowed_cidrs) > 0

  bootstrap = templatefile("${path.module}/templates/bootstrap.sh.tftpl", {
    cloud              = var.cloud
    fluxvm_version     = var.fluxvm_version
    fluxvm_install_url = var.fluxvm_install_url
    kairon_version     = var.kairon_version
    veyron_version     = var.veyron_version
    k3s_version        = var.k3s_version
    enable_k3s_kairon  = var.enable_k3s_kairon
    enable_veyron      = var.enable_veyron
  })

  user_data = templatefile("${path.module}/templates/cloud-init.yaml.tftpl", {
    bootstrap_b64 = base64encode(local.bootstrap)
  })
}

# Cross-variable rule (a variable validation cannot see other variables on every supported version).
resource "terraform_data" "checks" {
  lifecycle {
    precondition {
      condition     = !var.enable_veyron || var.enable_k3s_kairon
      error_message = "enable_veyron requires enable_k3s_kairon = true (Veyron runs in the k3s cluster and talks to Kairon)."
    }
  }
}
