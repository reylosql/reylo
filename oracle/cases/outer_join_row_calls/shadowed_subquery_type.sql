with src as (select 0 as customer_id)
select j.id from (
  with src as (select '9007199254740992'::float8 as customer_id)
  select b.id from bigkeys b join (select customer_id from src) p on p.customer_id = b.id
) j
