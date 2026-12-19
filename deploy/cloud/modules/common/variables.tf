variable "name" {
  description = "Name prefix for every resource (lowercase letters, digits, hyphens; 3-24 chars)."
  type        = string
  default     = "zyvor"

  validation {
    condition     = can(regex("^[a-z][a-z0-9-]{1,22}[a-z0-9]$", var.name))
    error_message = "name must be 3-24 characters, lowercase letters, digits and hyphens, starting with a letter."
  }
}

variable "cloud" {
  description = "Cloud label used in tags and the bootstrap log: aws, gcp or azure."
  type        = string

  validation {
    condition     = contains(["aws", "gcp", "azure"], var.cloud)
    error_message = "cloud must be aws, gcp or azure."
  }
}

variable "root_volume_gb" {
  description = "Root volume size in GB. FluxVM images plus k3s need room: minimum 100."
  type        = number
  default     = 100

  validation {
    condition     = var.root_volume_gb >= 100 && var.root_volume_gb <= 4096
    error_message = "root_volume_gb must be between 100 and 4096."
  }
}

variable "ssh_allowed_cidrs" {
  description = "CIDRs allowed to reach SSH (22). Empty list = SSH closed. 0.0.0.0/0 and ::/0 are refused."
  type        = list(string)
  default     = []

  validation {
    condition     = alltrue([for c in var.ssh_allowed_cidrs : can(cidrhost(c, 0))])
    error_message = "ssh_allowed_cidrs must contain valid CIDR blocks."
  }
  validation {
    condition     = !anytrue([for c in var.ssh_allowed_cidrs : contains(["0.0.0.0/0", "::/0"], c)])
    error_message = "ssh_allowed_cidrs must not be open to the world (0.0.0.0/0 or ::/0). Use your own address, e.g. 203.0.113.7/32."
  }
}

variable "studio_allowed_cidrs" {
  description = "CIDRs allowed to reach the Studio/console HTTPS port. Default empty = closed (use an ssh tunnel). 0.0.0.0/0 and ::/0 are refused."
  type        = list(string)
  default     = []

  validation {
    condition     = alltrue([for c in var.studio_allowed_cidrs : can(cidrhost(c, 0))])
    error_message = "studio_allowed_cidrs must contain valid CIDR blocks."
  }
  validation {
    condition     = !anytrue([for c in var.studio_allowed_cidrs : contains(["0.0.0.0/0", "::/0"], c)])
    error_message = "studio_allowed_cidrs must not be open to the world (0.0.0.0/0 or ::/0)."
  }
}

variable "studio_port" {
  description = "Port the Studio/console is published on when studio_allowed_cidrs is non-empty: 443 or 9443 (the fluxctl studio publish default)."
  type        = number
  default     = 9443

  validation {
    condition     = contains([443, 9443], var.studio_port)
    error_message = "studio_port must be 443 or 9443."
  }
}

variable "fluxvm_version" {
  description = "FluxVM release to install. 0.4.36 or newer is required for fluxctl user/token."
  type        = string
  default     = "0.4.36"

  validation {
    condition     = can(regex("^[0-9]+\\.[0-9]+\\.[0-9]+$", var.fluxvm_version))
    error_message = "fluxvm_version must look like 0.4.36 (no leading v)."
  }
}

variable "fluxvm_install_url" {
  description = "Installer script URL, as documented in docs/install.md. It runs as root on first boot: pin your own mirror or reviewed copy if you need to."
  type        = string
  default     = "https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh"

  validation {
    condition     = startswith(var.fluxvm_install_url, "https://")
    error_message = "fluxvm_install_url must be https."
  }
}

variable "enable_k3s_kairon" {
  description = "Install k3s and Kairon (kaironctl install) on the host."
  type        = bool
  default     = false
}

variable "enable_veyron" {
  description = "Install Veyron (ghcr.io/zyvorai/veyron) in the k3s cluster. Requires enable_k3s_kairon."
  type        = bool
  default     = false
}

variable "kairon_version" {
  description = "Kairon release tag for kaironctl. 0.10.14 or newer is advised (stack-guide.md)."
  type        = string
  default     = "v0.10.14"

  validation {
    condition     = can(regex("^v[0-9]+\\.[0-9]+\\.[0-9]+$", var.kairon_version))
    error_message = "kairon_version must look like v0.10.14."
  }
}

variable "veyron_version" {
  description = "Veyron image tag and chart git tag (without the v)."
  type        = string
  default     = "0.7.1"

  validation {
    condition     = can(regex("^[0-9]+\\.[0-9]+\\.[0-9]+$", var.veyron_version))
    error_message = "veyron_version must look like 0.7.1 (no leading v)."
  }
}

variable "k3s_version" {
  description = "k3s release (INSTALL_K3S_VERSION). Stack guide tested v1.37.4; verify it exists before use."
  type        = string
  default     = "v1.37.4+k3s1"
}

variable "extra_tags" {
  description = "Extra tags/labels merged over the defaults. Keys app and managed-by cannot be overridden."
  type        = map(string)
  default     = {}
}
