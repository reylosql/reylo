select
  case when i.cs = 'paid' then to_jsonb(i) end as checked,
  case when i.es = 'paid' then to_jsonb(i) end as labelled
from (select id, cs, es from invoices) i
