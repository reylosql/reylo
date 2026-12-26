select
  case cs when 'open' then 1 when 'paid' then 2 end as checked,
  case es when 'open' then 1 when 'paid' then 2 end as labelled
from invoices
