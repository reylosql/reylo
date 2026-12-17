select json_arrayagg(coalesce(json_object('id', id), '{}')) as o from users
