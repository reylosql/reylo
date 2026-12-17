select json_object('n', row_number() over w) as o, json_object('score', score, 'big', big, 't', id = 1) as doc from users window w as (order by id)
