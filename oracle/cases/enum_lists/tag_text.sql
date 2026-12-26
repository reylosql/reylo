select
  case cs when 'open' then jsonb_build_object('kind', cs::text) else jsonb_build_object('other', cs::text) end as checked,
  case es when 'open' then jsonb_build_object('kind', es::text) else jsonb_build_object('other', es::text) end as labelled
from invoices
