select (select json_arrayagg(isnull(json_array(score), '[]') order by id) as scores,
               json_arrayagg(isnull(json_query(N'[1]'), '[]') order by id) as docs,
               json_arrayagg(isnull(json_object('id': id), N'{ }') order by id) as objects,
               json_arrayagg(coalesce(json_array(id), '[]') order by id) as strings
        from posts for json path) as doc
