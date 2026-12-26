select
  case when i.cs = 'open' then jsonb_build_object('kind', i.cs) when i.cs in ('void', 'paid') then jsonb_build_object('kind', i.cs, 'at', paid_at) end as checked,
  case when i.es = 'open' then jsonb_build_object('kind', i.es) when i.es in ('void', 'paid') then jsonb_build_object('kind', i.es, 'at', paid_at) end as labelled
from invoices i
