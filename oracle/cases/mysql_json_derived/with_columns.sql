with scored (post, doc) as (select id, json_object('score', score) from posts) select doc, post from scored
