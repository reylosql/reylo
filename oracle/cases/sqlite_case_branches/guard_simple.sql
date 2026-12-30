select note from invoices
where case 0 when note is not null then 1 when 1 then null end
