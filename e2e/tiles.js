// An entry's actions live in a card that opens on hover or focus, so move the
// pointer onto the tile first.
module.exports.press = async (tile, name) => {
  await tile.hover();
  await tile.getByRole("button", { name }).click();
};
module.exports.openEdit = async (tile) => {
  await tile.hover();
  await tile.locator("details.edit summary").click();
};
