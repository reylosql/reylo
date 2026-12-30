-- The exact amount, including fractional trailing zeros.

select id, total, tax, day
from invoices
where id = :id
