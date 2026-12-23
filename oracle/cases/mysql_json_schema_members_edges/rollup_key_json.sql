select doc->'$.sub.plan' as p, count(*) as n from t group by doc->'$.sub.plan' with rollup
