# Plan against a MOCKED google provider: no credentials, no network, nothing is created.
mock_provider "google" {}

variables {
  project_id           = "example-project"
  ssh_public_key       = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeFakeFakeFakeFakeFakeFakeFakeFakeFake test"
  ssh_allowed_cidrs    = ["203.0.113.7/32"]
  studio_allowed_cidrs = []
}

run "default_plan_nested_virt_and_closed_studio" {
  command = plan

  assert {
    condition     = google_compute_instance.this.advanced_machine_features[0].enable_nested_virtualization == true
    error_message = "nested virtualisation must be on"
  }
  assert {
    condition     = length(google_compute_firewall.studio) == 0 && length(google_compute_firewall.ssh) == 1
    error_message = "studio closed, ssh allow-listed"
  }
  assert {
    condition     = google_compute_instance.this.labels["app"] == "zyvor" && google_compute_instance.this.labels["managed-by"] == "opentofu"
    error_message = "labels"
  }
}

run "e2_refused" {
  command = plan
  variables {
    machine_type = "e2-standard-4"
  }
  expect_failures = [var.machine_type]
}

run "amd_platform_refused" {
  command = plan
  variables {
    min_cpu_platform = "AMD Milan"
  }
  expect_failures = [var.min_cpu_platform]
}
