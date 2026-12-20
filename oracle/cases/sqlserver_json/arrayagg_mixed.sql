select user_id, json_objectagg(title : score) as by_title,
       json_arrayagg(id order by id) as ids, json_object('n': count(*)) as summary
from posts group by user_id
