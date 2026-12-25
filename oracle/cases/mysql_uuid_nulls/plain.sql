select bin_to_uuid(id) as id, bin_to_uuid(id, 1) as swapped, bin_to_uuid(id, null) as kept, (BIN_TO_UUID((id))) as nested, bin_to_uuid(parent) as parent from sessions
