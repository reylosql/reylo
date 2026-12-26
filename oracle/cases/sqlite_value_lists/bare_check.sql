select qty, n, off, coalesce(n, 0) as c, json_object('n', n) as doc from counts
