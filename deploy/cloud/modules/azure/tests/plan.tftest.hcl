# Plan against a MOCKED azurerm provider: no credentials, no network, nothing is created.
# The key below is a throwaway PUBLIC key generated for this test only (the azurerm provider validates the key format).
mock_provider "azurerm" {
  mock_resource "azurerm_public_ip" {
    defaults = {
      id = "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/rg/providers/Microsoft.Network/publicIPAddresses/ip"
    }
  }

  mock_resource "azurerm_subnet" {
    defaults = {
      id = "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/rg/providers/Microsoft.Network/virtualNetworks/vnet/subnets/sn"
    }
  }

  mock_resource "azurerm_network_interface" {
    defaults = {
      id = "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/rg/providers/Microsoft.Network/networkInterfaces/nic"
    }
  }

  mock_resource "azurerm_network_security_group" {
    defaults = {
      id = "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/rg/providers/Microsoft.Network/networkSecurityGroups/nsg"
    }
  }
}

variables {
  ssh_public_key       = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQD2DSQ2C6zMht9Y6ZXOsm8bEPgb3iizbt1hOWRKrznHlvGI7qXOo4t5ApApPD0yjpq4xJsMdiesydXQ7te7pmYkdu6M/B9pCMbPTAzDU1dfKO5tWNbUl7YtFI1NCq6+LSgZQMfnr1sNibpgbuoCRc9B0qpmh7HfkZPZ2dg2DXJeEaPTBdwWsDg7FOEptSlaMEg0m1PdWwlURPCGK9fxvTG345CO7VsXZMa5FmsoFX2VlzobnizYXlr6xu1uYrRwBT0wUps1gs8ywZNi5L0qaR+4H87KkgIPh8zv7+1q0uhFhJOGk8HtxX5ytpcqxBl15ouADPwNILmSmAbivUz04oXh test-only"
  ssh_allowed_cidrs    = ["203.0.113.7/32"]
  studio_allowed_cidrs = []
}

run "default_plan_password_login_off_and_studio_closed" {
  command = plan

  assert {
    condition     = azurerm_linux_virtual_machine.this.disable_password_authentication == true
    error_message = "password login must be disabled"
  }
  assert {
    condition     = length([for r in azurerm_network_security_group.this.security_rule : r if r.name == "studio"]) == 0
    error_message = "studio rule must not exist by default"
  }
  assert {
    condition     = azurerm_linux_virtual_machine.this.os_disk[0].disk_size_gb >= 100
    error_message = "disk >= 100"
  }
}

run "a_series_refused" {
  command = plan
  variables {
    vm_size = "Standard_A4_v2"
  }
  expect_failures = [var.vm_size]
}

run "b_series_refused" {
  command = plan
  variables {
    vm_size = "Standard_B4ms"
  }
  expect_failures = [var.vm_size]
}
