select json_arrayagg(d.docs) as docs from (select user_id, json_arrayagg(json_object('id', id)) as docs from posts group by user_id) d
