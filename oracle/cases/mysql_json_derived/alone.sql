select q.id, q.j from (select p.id, json_object('at', p.created_at, 'note', p.note) as j from posts p) q
