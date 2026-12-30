-- A document cast to a shorter type than a document's own, and a value read out of one, through a derived table.
select (select d.short, d.name, d.given from (select e.id, cast(json_query(e.payload, '$.tags') as nvarchar(200)) as short, cast(json_value(e.payload, '$.who') as nvarchar(200)) as name, json_value(e.payload, '$.who') as given from events e) d for json path) as names
