select json_arrayagg(id) as ids from posts where id < 0 having json_valid(max(at)) = 0
