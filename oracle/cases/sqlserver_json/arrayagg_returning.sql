select json_arrayagg(score order by id returning json) as scores from posts
