with scored as (select id, json_object('score', score, 'title', title) as doc from posts) select * from scored
