select u.id, c.doc from users u, lateral (select json_object('id', p.id, 'note', p.note, 'user', u.name) as doc from posts p where p.user_id = u.id order by p.id limit 1) c
