select n, (select json_arrayagg(json_object('id', bin_to_uuid(c.id), 'parent', bin_to_uuid(c.parent))) from sessions c where c.parent = s.id) as children from sessions s
