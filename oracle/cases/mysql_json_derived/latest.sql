select json_arrayagg(q.j) as posts from (select json_object('id', p.id, 'score', p.score) as j from posts p order by p.created_at desc limit 2) q
