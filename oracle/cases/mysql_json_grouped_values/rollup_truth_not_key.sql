select json_object('k', p.title = 'a', 'l', p.title like 'b%') as o from posts p group by p.title with rollup
