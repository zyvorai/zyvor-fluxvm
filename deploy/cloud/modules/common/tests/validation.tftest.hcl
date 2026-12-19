# Offline tests: no provider, no credentials. Run: tofu test (in this directory, after tofu init -backend=false).

variables {
  cloud = "aws"
}

run "defaults_render_user_data_without_secrets" {
  command = plan

  assert {
    condition     = length(output.user_data) > 0 && startswith(output.user_data, "#cloud-config")
    error_message = "user_data must be a cloud-config document"
  }
  assert {
    condition     = output.tags["app"] == "zyvor" && output.tags["managed-by"] == "opentofu"
    error_message = "mandatory tags missing"
  }
  assert {
    condition     = output.studio_open == false
    error_message = "Studio must be closed by default"
  }
}

run "extra_tags_cannot_override_mandatory" {
  command = plan
  variables {
    extra_tags = { app = "other", team = "x" }
  }
  assert {
    condition     = output.tags["app"] == "zyvor" && output.tags["team"] == "x"
    error_message = "app tag must win over extra_tags"
  }
}

run "world_open_ssh_refused" {
  command = plan
  variables {
    ssh_allowed_cidrs = ["0.0.0.0/0"]
  }
  expect_failures = [var.ssh_allowed_cidrs]
}

run "world_open_studio_refused_v6" {
  command = plan
  variables {
    studio_allowed_cidrs = ["::/0"]
  }
  expect_failures = [var.studio_allowed_cidrs]
}

run "bad_cidr_refused" {
  command = plan
  variables {
    ssh_allowed_cidrs = ["not-a-cidr"]
  }
  expect_failures = [var.ssh_allowed_cidrs]
}

run "small_disk_refused" {
  command = plan
  variables {
    root_volume_gb = 50
  }
  expect_failures = [var.root_volume_gb]
}

run "bad_studio_port_refused" {
  command = plan
  variables {
    studio_port = 8443
  }
  expect_failures = [var.studio_port]
}

run "veyron_requires_k3s" {
  command = plan
  variables {
    enable_veyron     = true
    enable_k3s_kairon = false
  }
  expect_failures = [terraform_data.checks]
}

run "full_stack_renders" {
  command = plan
  variables {
    enable_veyron     = true
    enable_k3s_kairon = true
  }
  assert {
    condition     = length(output.user_data) > 1000
    error_message = "expected a larger bootstrap with k3s and veyron"
  }
}
