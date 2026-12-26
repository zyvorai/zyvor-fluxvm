variable "name" {
  description = "Name prefix for every resource."
  type        = string
  default     = "zyvor"
}

variable "location" {
  description = "Azure region, e.g. westeurope."
  type        = string
  default     = "westeurope"
}

variable "vm_size" {
  description = <<-EOT
    VM size. COST WARNING: billed continuously while the VM exists (deallocate or destroy when unused). Nested
    virtualisation is supported on Dv3/Dsv3, Ev3/Esv3 and newer Intel/AMD v4/v5 general-purpose families, but NOT on
    Av2, B-series or Arm (Dpsv5) sizes (VERIFY in the Azure docs "Nested virtualization in Azure" for your region).
    Default Standard_D4s_v5.
  EOT
  type        = string
  default     = "Standard_D4s_v5"

  validation {
    condition     = can(regex("^Standard_(D|E)[0-9]+(d|a|ds|s|as|ads|ls|lds)?_v[3-6]$", var.vm_size))
    error_message = "vm_size must be a Dv3/Dsv3/Ev3/Esv3 or newer D/E series size (v3 to v6). A, B and Arm sizes are refused."
  }
}

variable "admin_user" {
  type    = string
  default = "azureuser"
}

variable "vnet_cidr" {
  type    = string
  default = "10.42.0.0/16"
}

variable "subnet_cidr" {
  type    = string
  default = "10.42.1.0/24"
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

