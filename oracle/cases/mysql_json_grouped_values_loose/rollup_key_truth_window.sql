select json_arrayagg(json_object('k', p.title = 'a')) over () as o from posts p group by p.title = 'a' with rollup
