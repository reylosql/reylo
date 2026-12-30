-- A computed column is a table's, whose text is a document where its expression makes one.
select (select e.id, e.tags, e.whole, e.who, e.payload from events e for json path) as events
