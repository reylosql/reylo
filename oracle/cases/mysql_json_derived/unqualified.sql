select name, doc from users join (select user_id, json_object('n', count(*)) as doc from posts group by user_id) d on d.user_id = users.id
