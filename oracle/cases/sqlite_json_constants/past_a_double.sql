-- A whole number no double keeps stays the integer it is beside a float, and one a double keeps is the float's.
select case when id = 1 then json_object('v', 9007199254740993) else json_object('v', id * 5e-1) end as past, case when id = 1 then json_object('v', 9007199254740994) else json_object('v', id * 5e-1) end as kept from payment
