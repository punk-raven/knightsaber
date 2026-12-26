variable "tenancy_ocid" {
  type        = string
  description = "Tenancy that gets the server's own compartment."

  validation {
    condition     = startswith(var.tenancy_ocid, "ocid1.tenancy.")
    error_message = "Give a tenancy OCID."
  }
}

variable "hostname" {
  type        = string
  description = "Public name of the server, for example reviews.example.com."

  validation {
    condition     = can(regex("^([a-z0-9]([a-z0-9-]*[a-z0-9])?\\.)+[a-z]{2,}$", var.hostname))
    error_message = "Give a host name in lower case, without https:// or a path."
  }
}

variable "ssh_allowed_cidr" {
  type        = string
  description = "The only IPv4 address that may use SSH, for example 203.0.113.7/32."

  validation {
    condition     = can(cidrnetmask(var.ssh_allowed_cidr)) && endswith(var.ssh_allowed_cidr, "/32")
    error_message = "Give one IPv4 address that ends in /32."
  }
}

variable "ssh_public_key_path" {
  type        = string
  description = "Public key that may sign in to the VM. The private key has the same name without .pub."
  default     = "~/.ssh/id_ed25519_oci.pub"

  validation {
    condition     = endswith(var.ssh_public_key_path, ".pub")
    error_message = "Give the path of a .pub file."
  }
}

variable "oci_profile" {
  type        = string
  description = "Profile in ~/.oci/config with a current session token."
  default     = "DEFAULT"
}

variable "region" {
  type        = string
  description = "Must be the home region: compartments are managed there and the free ARM hours apply there."
  default     = "ap-mumbai-1"
}

variable "image_name" {
  type        = string
  description = "Exact Oracle platform image, Ubuntu 24.04 for ARM. Only read when the VM is created."
  default     = "Canonical-Ubuntu-24.04-aarch64-2026.11.05-0"
}

variable "allow_destroy" {
  type        = bool
  description = "Lifts the protection of the VM, its disk and its address. Only for replacing or destroying them."
  default     = false
}
