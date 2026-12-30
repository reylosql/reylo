select doc -> 'kind'::varchar(1) as k, doc ->> 'name'::varchar(2) as n, doc #> array['kind']::varchar(1)[]::text[] as p, doc -> 'kind'::varchar as whole from docs
