select
  jsonb_agg(case cs when 'open' then jsonb_build_object('kind', cs) when 'paid' then jsonb_build_object('kind', cs, 'at', paid_at) when 'void' then jsonb_build_object('kind', cs, 'id', id) end order by id) as checked,
  jsonb_agg(case es when 'open' then jsonb_build_object('kind', es) when 'paid' then jsonb_build_object('kind', es, 'at', paid_at) when 'void' then jsonb_build_object('kind', es, 'id', id) end order by id) as labelled
from invoices
