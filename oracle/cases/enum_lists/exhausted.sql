select
  case cs when 'open' then 1 when 'paid' then 2 when 'void' then 3 end as checked,
  case es when 'open' then 1 when 'paid' then 2 when 'void' then 3 end as labelled,
  jsonb_build_object('n', case cs when 'open' then jsonb_build_array(1) when 'paid' then jsonb_build_array(2) when 'void' then jsonb_build_array(3) end) as checked_inside,
  jsonb_build_object('n', case es when 'open' then jsonb_build_array(1) when 'paid' then jsonb_build_array(2) when 'void' then jsonb_build_array(3) end) as labelled_inside
from invoices
