select nullif('01', id)::text as a, coalesce('01', null::int4)::text as b, nullif('a ', (select code from padded where id = 1))::text as c from orgs
