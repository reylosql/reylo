with kept as (insert into orders :rows::rows(details jsonb not null) returning id) insert into tagged :rows::rows(details jsonb not null)
