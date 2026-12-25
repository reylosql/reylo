select json_arrayagg(bin_to_uuid(id)) as ids, json_arrayagg(bin_to_uuid(parent)) as parents from sessions
