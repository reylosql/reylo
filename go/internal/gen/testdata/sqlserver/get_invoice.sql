select i.*, (select i.id, i.total, i.discount, i.due for json path, without_array_wrapper) as doc
from invoices i
where i.id = :id
