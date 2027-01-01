with kept as (insert into orders :rows::rows(details jsonb not null) returning id) insert into lists (tags) select r.details from :rows::rows(details jsonb not null) as r
