with recursive r(n, x) as (
  select 1, 'x'::text
  union all
  select n + 1, r.pg_column_compression from r where n < 2
)
select r.x from r
