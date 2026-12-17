select p.user_id as uid, json_object('user', p.user_id, 'posts', coalesce(json_arrayagg(p.id), json_array()), 'cast', cast(coalesce(json_arrayagg(p.id), '[]') as json)) as o from posts p group by uid
