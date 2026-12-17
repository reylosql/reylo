select json_object('total', p.user_id is null, 'user', p.user_id, 'kind', true) as o from posts p group by p.user_id with rollup
