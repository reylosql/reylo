select d.user_id, d.scores from (select user_id, json_arrayagg(score) as scores from posts group by user_id with rollup) d
