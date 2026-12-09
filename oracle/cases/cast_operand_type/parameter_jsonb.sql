select :p::nullable(jsonb) as j, coalesce(:p, 'null')::int as n
