select json_object('k', coalesce(json_object('id', u.id), u.raw), 'i', ifnull(json_object('id', u.id), u.raw)) as o from users u
