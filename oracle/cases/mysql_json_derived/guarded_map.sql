select u.id, ifnull(c.scores, json_object()) as scores from users u left join (select user_id, json_objectagg(title, score) as scores from posts group by user_id) c on c.user_id = u.id
