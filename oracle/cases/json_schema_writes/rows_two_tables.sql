with kept as (insert into orders :rows::rows(details jsonb not null) returning id) insert into plain :rows::rows(details jsonb not null)
