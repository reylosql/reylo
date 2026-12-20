with src as (select 0 as customer_id)
select j.id from (
  with src as (select '9007199254740992'::float8 as customer_id),
       k as (select customer_id from src)
  select b.id from bigkeys b join k p on p.customer_id = b.id
) j
