select json_object('top', max(case when id > 1 then :a else :b end)) as doc from t0
