select nullif(1, 1) as v, count(*) as c from docs where nullif(1, 1) is not null
