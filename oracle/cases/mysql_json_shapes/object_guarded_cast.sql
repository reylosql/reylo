select json_object('posts', cast(coalesce(json_arrayagg(p.id), '[]') as json), 'o', cast(ifnull(json_object('id', p.user_id), '{}') as json)) as o from posts p group by p.user_id
