# One Compute Engine VM with nested virtualisation, in its own VPC. No credentials are read or stored by this module.

module "common" {
  source = "../common"

  cloud                = "gcp"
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

# Ubuntu 24.04 LTS, x86_64, from Canonical's public project.
data "google_compute_image" "ubuntu" {
  project = "ubuntu-os-cloud"
  family  = "ubuntu-2404-lts-amd64"
}

resource "google_compute_network" "this" {
  project                 = var.project_id
  name                    = "${var.name}-net"
  auto_create_subnetworks = false
}

resource "google_compute_subnetwork" "this" {
  project       = var.project_id
  name          = "${var.name}-subnet"
  region        = var.region
  network       = google_compute_network.this.id
  ip_cidr_range = var.network_cidr
}

# GCP denies ingress by default; rules exist only when a CIDR list is non-empty.
resource "google_compute_firewall" "ssh" {
  count         = length(var.ssh_allowed_cidrs) > 0 ? 1 : 0
  project       = var.project_id
  name          = "${var.name}-ssh"
  network       = google_compute_network.this.name
  direction     = "INGRESS"
  source_ranges = var.ssh_allowed_cidrs
  target_tags   = [var.name]

  allow {
    protocol = "tcp"
    ports    = ["22"]
  }
}

resource "google_compute_firewall" "studio" {
  count         = length(var.studio_allowed_cidrs) > 0 ? 1 : 0
  project       = var.project_id
  name          = "${var.name}-studio"
  network       = google_compute_network.this.name
  direction     = "INGRESS"
  source_ranges = var.studio_allowed_cidrs
  target_tags   = [var.name]

  allow {
    protocol = "tcp"
    ports    = [tostring(var.studio_port)]
  }
}

resource "google_compute_address" "this" {
  project = var.project_id
  name    = "${var.name}-ip"
  region  = var.region
}

resource "google_compute_instance" "this" {
  project      = var.project_id
  name         = var.name
  zone         = var.zone
  machine_type = var.machine_type
  # Nested virtualisation requires an Intel platform at Haswell or newer.
  min_cpu_platform = var.min_cpu_platform
  tags             = [var.name]
  labels           = module.common.labels

  advanced_machine_features {
    enable_nested_virtualization = true
  }

  boot_disk {
    initialize_params {
      image  = data.google_compute_image.ubuntu.self_link
      size   = var.root_volume_gb
      type   = "pd-balanced"
      labels = module.common.labels
    }
  }

  network_interface {
    subnetwork = google_compute_subnetwork.this.id
    access_config {
      nat_ip = google_compute_address.this.address
    }
  }

  shielded_instance_config {
    enable_secure_boot          = true
    enable_vtpm                 = true
    enable_integrity_monitoring = true
  }

  metadata = {
    ssh-keys               = "${var.admin_user}:${var.ssh_public_key}"
    user-data              = module.common.user_data
    block-project-ssh-keys = "true"
    enable-oslogin         = "FALSE"
  }

  # The VM must not be live-migrated or preempted mid-bootstrap; nested virtualisation also blocks live migration.
  scheduling {
    on_host_maintenance = "TERMINATE"
    automatic_restart   = true
  }
}
