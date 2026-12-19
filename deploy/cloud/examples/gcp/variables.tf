variable "project_id" {
  type = string
}

variable "region" {
  type    = string
  default = "us-central1"
}

variable "zone" {
  type    = string
  default = "us-central1-a"
}

variable "machine_type" {
  description = "Intel family with nested virtualisation (n2-standard-4 default). COSTS REAL MONEY."
  type        = string
  default     = "n2-standard-4"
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
