select json_object('k', p.title = 'a', 't', p.title) as o from posts p group by p.title, p.title = 'a' with rollup
