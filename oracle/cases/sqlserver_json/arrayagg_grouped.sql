select user_id, json_arrayagg(score order by id absent on null) as scores, json_arrayagg(json_object('id': id, 'title': title)) as details from posts group by user_id
