select json_object('box', box, 'made', st_buffer(a, 0), 'corner', c.a) as o from boxes b join corners c on c.id = b.id
