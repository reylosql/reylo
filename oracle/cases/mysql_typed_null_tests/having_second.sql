select json_arrayagg(id) as ids, max(n) as top from posts where id < 0 having second(cast(max(n) as double)) is not null
