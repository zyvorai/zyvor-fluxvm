# Plan against a MOCKED aws provider: no credentials, no network, nothing is created.
mock_provider "aws" {}

variables {
  ssh_public_key       = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeFakeFakeFakeFakeFakeFakeFakeFakeFake test"
  ssh_allowed_cidrs    = ["203.0.113.7/32"]
  studio_allowed_cidrs = []
}

run "default_plan_is_closed_and_encrypted" {
  command = plan

  assert {
    condition     = length(aws_vpc_security_group_ingress_rule.studio) == 0
    error_message = "Studio ingress must not exist by default"
  }
  assert {
    condition     = length(aws_vpc_security_group_ingress_rule.ssh) == 1
    error_message = "one SSH rule expected"
  }
  assert {
    condition     = aws_instance.this.root_block_device[0].encrypted && aws_instance.this.root_block_device[0].volume_size >= 100
    error_message = "root volume must be encrypted and >= 100 GB"
  }
  assert {
    condition     = aws_instance.this.metadata_options[0].http_tokens == "required"
    error_message = "IMDSv2 required"
  }
  assert {
    condition     = aws_instance.this.tags["app"] == "zyvor" && aws_instance.this.tags["managed-by"] == "opentofu"
    error_message = "tags"
  }
}

run "studio_rule_only_for_allowlist" {
  command = plan
  variables {
    studio_allowed_cidrs = ["198.51.100.0/24"]
    studio_port          = 443
  }
  assert {
    condition     = aws_vpc_security_group_ingress_rule.studio["198.51.100.0/24"].from_port == 443
    error_message = "studio port"
  }
}

run "metal_with_nested_flag_refused" {
  command = plan
  variables {
    instance_type = "c5.metal"
  }
  expect_failures = [aws_instance.this]
}

run "metal_without_nested_flag_ok" {
  command = plan
  variables {
    instance_type         = "c5.metal"
    nested_virtualization = false
  }
}
