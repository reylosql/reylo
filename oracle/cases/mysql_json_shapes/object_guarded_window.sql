select json_object('id', p.id, 'ids', coalesce(json_arrayagg(p.id) over w, json_array()), 'text', coalesce(json_arrayagg(p.id) over w, '[]')) as o from posts p window w as (partition by p.user_id)
