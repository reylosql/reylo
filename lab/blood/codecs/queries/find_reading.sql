select id, day, clock, civil, at, total, price, meta, embedding, span, host, net, json_build_object('total', total) as doc from readings where id = :id
