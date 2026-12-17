select coalesce(json_object('id', id), doc) as o, coalesce(json_object('id', id), name) as t from users
