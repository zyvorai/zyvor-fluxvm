terraform {
  required_version = ">= 1.6.0"

  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = ">= 6.0, < 7.0"
    }
  }
}

provider "aws" {
  region = var.region
  # Credentials come from the environment or a profile, never from this repository. Nothing is applied by CI.
  default_tags {
    tags = { app = "zyvor", "managed-by" = "opentofu" }
  }
}
