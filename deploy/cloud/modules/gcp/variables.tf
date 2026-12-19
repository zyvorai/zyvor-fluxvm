variable "name" {
  description = "Name prefix for every resource."
  type        = string
  default     = "zyvor"
}

variable "project_id" {
  description = "GCP project ID to create resources in."
  type        = string
}

variable "region" {
  type    = string
  default = "us-central1"
}

variable "zone" {
  description = "Zone, e.g. us-central1-a. Must offer the machine type and min_cpu_platform."
  type        = string
  default     = "us-central1-a"
}

variable "machine_type" {
  description = <<-EOT
    Compute Engine machine type. COST WARNING: n2-standard-4 is billed continuously while it exists. Nested virtualisation
    needs an Intel family that supports it (n1, n2, c2, c3, m-series; VERIFY the current list in the Compute Engine docs:
    "Enabling nested virtualization"). It is NOT available on E2, on Arm (t2a, c4a) and, per the docs at the time of
    writing, not on AMD families such as n2d/c2d (VERIFY: support for AMD was announced later).
  EOT
  type        = string
  default     = "n2-standard-4"

  validation {
    condition     = can(regex("^(n1|n2|c2|c3|m1|m2|m3)-", var.machine_type))
    error_message = "machine_type must be from a nested-virtualisation capable Intel family (n1, n2, c2, c3, m1, m2, m3). E2, n2d, c2d and Arm families are refused."
  }
}

variable "min_cpu_platform" {
  description = "Minimum CPU platform. Nested virtualisation requires Intel Haswell or newer."
  type        = string
  default     = "Intel Cascade Lake"

  validation {
    condition = contains([
      "Intel Haswell", "Intel Broadwell", "Intel Skylake", "Intel Cascade Lake", "Intel Ice Lake", "Intel Sapphire Rapids",
    ], var.min_cpu_platform)
    error_message = "min_cpu_platform must be an Intel platform at Haswell or newer (nested virtualisation requirement)."
  }
}

variable "network_cidr" {
  type    = string
  default = "10.42.1.0/24"
}

variable "admin_user" {
  description = "Linux user that receives ssh_public_key."
  type        = string
  default     = "ubuntu"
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
  default = "0.4.36"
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

