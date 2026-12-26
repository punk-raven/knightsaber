locals {
  name = "knightsaber"
  tags = {
    project = "knightsaber"
  }
}

resource "oci_identity_compartment" "server" {
  compartment_id = var.tenancy_ocid
  name           = local.name
  description    = "Self-hosted pull request reviewer"
  enable_delete  = true
  freeform_tags  = local.tags

  lifecycle {
    prevent_destroy = !var.allow_destroy
  }
}

# Oracle's other services answer 404 for a compartment until its creation has spread.
resource "time_sleep" "compartment_ready" {
  create_duration = "60s"
  triggers        = { compartment_id = oci_identity_compartment.server.id }
}

locals {
  compartment_id = time_sleep.compartment_ready.triggers["compartment_id"]
}

resource "oci_core_vcn" "server" {
  compartment_id = local.compartment_id
  display_name   = local.name
  cidr_blocks    = ["10.78.0.0/24"]
  freeform_tags  = local.tags
}

resource "oci_core_internet_gateway" "server" {
  compartment_id = local.compartment_id
  vcn_id         = oci_core_vcn.server.id
  display_name   = local.name
  freeform_tags  = local.tags
}

resource "oci_core_default_route_table" "server" {
  manage_default_resource_id = oci_core_vcn.server.default_route_table_id
  freeform_tags              = local.tags

  route_rules {
    destination       = "0.0.0.0/0"
    network_entity_id = oci_core_internet_gateway.server.id
  }
}

# Replaces the rules Oracle puts in every new network, which allow SSH from anywhere.
resource "oci_core_default_security_list" "server" {
  manage_default_resource_id = oci_core_vcn.server.default_security_list_id
  freeform_tags              = local.tags

  ingress_security_rules {
    source   = var.ssh_allowed_cidr
    protocol = "6"
    tcp_options {
      min = 22
      max = 22
    }
  }

  dynamic "ingress_security_rules" {
    for_each = [80, 443]
    content {
      source   = "0.0.0.0/0"
      protocol = "6"
      tcp_options {
        min = ingress_security_rules.value
        max = ingress_security_rules.value
      }
    }
  }

  # "Fragmentation needed". Without it, large answers never reach clients behind a smaller MTU.
  ingress_security_rules {
    source   = "0.0.0.0/0"
    protocol = "1"
    icmp_options {
      type = 3
      code = 4
    }
  }

  dynamic "egress_security_rules" {
    for_each = [53, 80, 443]
    content {
      destination = "0.0.0.0/0"
      protocol    = "6"
      tcp_options {
        min = egress_security_rules.value
        max = egress_security_rules.value
      }
    }
  }

  egress_security_rules {
    destination = "0.0.0.0/0"
    protocol    = "17"
    udp_options {
      min = 53
      max = 53
    }
  }
}

resource "oci_core_subnet" "server" {
  compartment_id = local.compartment_id
  vcn_id         = oci_core_vcn.server.id
  display_name   = local.name
  cidr_block     = "10.78.0.0/28"
  freeform_tags  = local.tags
}

data "oci_identity_availability_domains" "home" {
  compartment_id = var.tenancy_ocid
}

data "oci_core_images" "ubuntu" {
  compartment_id = var.tenancy_ocid
  display_name   = var.image_name
}

resource "oci_core_instance" "server" {
  compartment_id      = local.compartment_id
  availability_domain = data.oci_identity_availability_domains.home.availability_domains[0].name
  display_name        = local.name
  shape               = "VM.Standard.A1.Flex"
  freeform_tags       = local.tags

  # Keeps the disk even when the VM is terminated outside OpenTofu.
  preserve_boot_volume = !var.allow_destroy

  shape_config {
    ocpus         = 1
    memory_in_gbs = 4
  }

  source_details {
    source_type             = "image"
    source_id               = one(data.oci_core_images.ubuntu.images).id
    boot_volume_size_in_gbs = 50
  }

  # The reserved address below takes the place of a temporary one.
  create_vnic_details {
    subnet_id        = oci_core_subnet.server.id
    assign_public_ip = false
    freeform_tags    = local.tags
  }

  instance_options {
    are_legacy_imds_endpoints_disabled = true
  }

  agent_config {
    are_all_plugins_disabled = true
    is_management_disabled   = true
    is_monitoring_disabled   = true
  }

  metadata = {
    ssh_authorized_keys = trimspace(file(pathexpand(var.ssh_public_key_path)))
    user_data           = filebase64("${path.module}/cloud-init.yaml")
  }

  lifecycle {
    prevent_destroy = !var.allow_destroy
    # Both are only read at first boot, and a change would replace the VM.
    ignore_changes = [metadata, source_details[0].source_id]
  }

  depends_on = [oci_core_default_route_table.server, oci_core_default_security_list.server]
}

data "oci_core_private_ips" "server" {
  subnet_id  = oci_core_subnet.server.id
  ip_address = oci_core_instance.server.private_ip
}

# Separate from the VM, so the DNS record stays right when the VM is replaced.
resource "oci_core_public_ip" "server" {
  compartment_id = local.compartment_id
  display_name   = local.name
  lifetime       = "RESERVED"
  private_ip_id  = one(data.oci_core_private_ips.server.private_ips).id
  freeform_tags  = local.tags

  lifecycle {
    prevent_destroy = !var.allow_destroy
  }
}
