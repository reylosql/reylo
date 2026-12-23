-- Two branches of one kind and other keys stay two documents, and one of another kind and the same keys joins its like.
select case when id = 1 then json_object('kind', 'card', 'id', id) when id = 2 then json_object('kind', 'card', 'last4', last4) when id = 3 then json_object('kind', 'bank', 'id', id) else json_object('kind', 'bank', 'iban', iban) end as method from payment
