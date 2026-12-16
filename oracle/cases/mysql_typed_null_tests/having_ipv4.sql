select json_arrayagg(id) as ids, max(n) as top from posts where id < 0 having not is_ipv4(max(n))
