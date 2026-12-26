select
  case cs when 'open' then jsonb_build_object('kind', cs, 'due', due_on) when 'paid' then jsonb_build_object('kind', cs, 'paid_at', paid_at) when 'void' then jsonb_build_object('kind', cs) end as checked,
  case es when 'open' then jsonb_build_object('kind', es, 'due', due_on) when 'paid' then jsonb_build_object('kind', es, 'paid_at', paid_at) when 'void' then jsonb_build_object('kind', es) end as labelled
from invoices
