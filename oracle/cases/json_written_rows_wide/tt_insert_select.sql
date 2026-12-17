insert into tt select id + 100000, tag, qty, score, tags from t limit 1 returning tag || '' as x, jsonb_build_object('x', tag || '', 't', tag) as doc
