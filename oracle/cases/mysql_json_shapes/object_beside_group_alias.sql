select id as i, json_object('n', count(*)) as o, json_object('score', score, 't', id = 1) as doc from users group by i
