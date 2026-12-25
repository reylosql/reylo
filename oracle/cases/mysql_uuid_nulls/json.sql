select json_object('id', bin_to_uuid(id), 'parent', bin_to_uuid(parent), 'n', n) as o from sessions
