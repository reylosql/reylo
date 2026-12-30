select centre::text as centre, boxes::text as boxes, raws::text as raws, docs::text as docs, paid::numeric::text as paid, closes::text as closes from shapes where id = :id
