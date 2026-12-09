select d.id, coalesce(gt(d.id), '0')::int as n from docs d
