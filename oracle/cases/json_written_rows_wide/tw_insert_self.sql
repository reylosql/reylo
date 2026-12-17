insert into tw select id + 100000, tag, qty, score, tags from tw limit 1 returning qty + 0 as x, jsonb_build_object('q', qty + 0, 'qq', qty) as doc
