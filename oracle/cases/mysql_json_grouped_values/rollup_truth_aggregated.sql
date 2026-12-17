select json_arrayagg(json_object('k', p.title = 'a')) as o from posts p group by p.user_id with rollup
