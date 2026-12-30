-- A whole number no double keeps stays the integer it is beside a float, and one a double keeps is the float's.
select case when id = 1 then jsonb_build_object('v', 9007199254740993) else jsonb_build_object('v', ratio) end as past, case when id = 1 then json_build_object('v', 9007199254740994) else json_build_object('v', ratio) end as kept from fee where id < 3
