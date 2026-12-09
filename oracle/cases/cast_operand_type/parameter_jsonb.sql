with input as (select :p::nullable(jsonb) as p) select coalesce(p, 'null')::int as n from input
