select json_arrayagg(score) as scores, isnull(json_arrayagg(score), '[]') as fallback from posts where 1 = 0
