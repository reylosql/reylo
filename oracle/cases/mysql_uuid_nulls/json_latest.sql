select json_object('id', bin_to_uuid(max(id))) as o from sessions
