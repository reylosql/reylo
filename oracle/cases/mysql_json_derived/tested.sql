select u.id, d.doc from users u left join (select user_id, json_object('n', count(*)) as doc from posts group by user_id) d on d.user_id = u.id where d.doc is not null
