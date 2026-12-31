select cast(round(total * :rate, 2) as decimal(20, 2)) as converted, total in (:low, :high) as matched from invoices where id = :id
