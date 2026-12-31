select u.id, (select d.doc from (select p.user_id, json_object('score', p.score) as doc from posts p) d where d.user_id = u.id limit 1) as doc from users u
