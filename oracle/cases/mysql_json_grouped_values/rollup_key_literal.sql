select json_object('k', true, 'n', p.title) as o from posts p group by p.title, true with rollup
