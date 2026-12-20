select pg_typeof.ordinality from orders o left join pg_get_keywords() with ordinality pg_typeof on o.id > 100 where pg_typeof.pg_typeof is not null
