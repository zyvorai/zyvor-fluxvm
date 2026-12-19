variable "location" {
  type    = string
  default = "westeurope"
}

variable "vm_size" {
  description = "Dsv5 default; nested virtualisation (VERIFY). COSTS REAL MONEY."
  type        = string
  default     = "Standard_D4s_v5"
}

variable "ssh_public_key" {
  description = "OpenSSH PUBLIC key line."
  type        = string
}

variable "ssh_allowed_cidrs" {
  description = "Your address as a /32, e.g. [\"203.0.113.7/32\"]. Empty = SSH closed."
  type        = list(string)
  default     = []
}

variable "studio_allowed_cidrs" {
  description = "Who may reach the Studio HTTPS port. Default empty = closed; use the ssh tunnel."
  type        = list(string)
  default     = []
}

variable "enable_k3s_kairon" {
  type    = bool
  default = false
}

variable "enable_veyron" {
  type    = bool
  default = false
}
