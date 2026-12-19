variable "region" {
  type    = string
  default = "eu-central-1"
}

variable "instance_type" {
  description = "Default m8i.xlarge (nested virt, VERIFY). Use c5.metal + nested_virtualization=false for bare metal. COSTS REAL MONEY."
  type        = string
  default     = "m8i.xlarge"
}

variable "nested_virtualization" {
  type    = bool
  default = true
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
