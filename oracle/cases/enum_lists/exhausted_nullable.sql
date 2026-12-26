select
  case cn when 'open' then 1 when 'paid' then 2 when 'void' then 3 end as checked,
  case en when 'open' then 1 when 'paid' then 2 when 'void' then 3 end as labelled,
  case en when 'open' then jsonb_build_object('kind', en) when 'paid' then jsonb_build_object('kind', en) when 'void' then jsonb_build_object('kind', en) end as built
from invoices
