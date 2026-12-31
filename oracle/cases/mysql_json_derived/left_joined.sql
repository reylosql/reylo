select u.id, c.posts from users u left join (select user_id, json_arrayagg(json_object('id', id, 'at', created_at)) as posts from posts group by user_id) c on c.user_id = u.id
