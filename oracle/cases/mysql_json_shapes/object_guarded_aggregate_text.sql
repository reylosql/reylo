select json_object('k', coalesce(json_arrayagg(p.id), '[]'), 'o', ifnull(json_object('id', p.user_id), '{}')) as o from posts p group by p.user_id
