use baluarte_2d::Terrain;

fn main() {
    let terrain = Terrain::new();

    println!("Baluarte 2D - terrain chunk foundation");
    println!("Chunk size: 32x32 cells");
    println!("Allocated chunks: {}", terrain.chunk_count());
    println!("Terrain generation and rendering are not part of this milestone yet.");
}
