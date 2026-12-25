select État as s, l.* from (select state as État from swaps) l right join (select mode as état from swaps) r using (État)
