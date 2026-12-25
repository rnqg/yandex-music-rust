use ort::{session::Session, value::Tensor};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, io::{Read, Write}, path::PathBuf, sync::{Mutex, OnceLock, atomic::{AtomicBool, AtomicU64, Ordering}}, time::Duration};

type Result<T> = std::result::Result<T, String>;

struct Model {
    name: &'static str,
    url: &'static str,
    sha: &'static str,
    size: usize,
}

const EVENTS: Model = Model {
    name: "events-1510041d.onnx",
    url: "https://huggingface.co/rostrumstudios/yamnet/resolve/8a60ee8ab77a3306461331f5011a1df603f4b38b/yamnet.onnx",
    sha: "1510041dce24a2e9e84ec546807ac408ae496da6d1ed41bc3ccba649623f8e19",
    size: 16_093_603,
};
const VOCALS: Model = Model {
    name: "vocals-f27742bb.onnx",
    url: "https://huggingface.co/MixDirective/open-unmix-umxhq-vocals-onnx/resolve/e06097d3193a4c3168b5ddd2a479a680b1176c16/model.onnx",
    sha: "f27742bb52b24cb039614dc76d0764e279df3eb2a9d6daa82c6daee3369ec747",
    size: 35_623_512,
};

const BASS: Model = Model {
    name: "bass-8931033f.onnx",
    url: "https://huggingface.co/MixDirective/open-unmix-umxhq-bass-onnx/resolve/1e980d2915fe2c822925b2608d6d8e815d8d90e2/model.onnx",
    sha: "8931033f04666fdcf300d610579351d74275a6c55dd4346009290c844033726f",
    size: 35623502,
};
const DRUMS: Model = Model {
    name: "drums-471628e1.onnx",
    url: "https://huggingface.co/MixDirective/open-unmix-umxhq-drums-onnx/resolve/47785d6b58acbda9a4db7f37f63703ac512e45aa/model.onnx",
    sha: "471628e1e48138a634f962a89f622929980cf5485ed0a4e6e648e9dfcd1145d9",
    size: 35623507,
};
const OTHER: Model = Model {
    name: "other-fe62c1d8.onnx",
    url: "https://huggingface.co/MixDirective/open-unmix-umxhq-other-onnx/resolve/5b743f7c74e1949ab43ba12077b357850bc75754/model.onnx",
    sha: "fe62c1d8fb8326c7e68540a675dfa186a2b131f763fb41050ea5e9a9859eb76e",
    size: 35623507,
};
const HYBRID: Model = Model {
    name: "htdemucs-1bd0abd2.onnx",
    url: "https://huggingface.co/Healthykid/htdemucs-onnx/resolve/1ef01bc955771d21af8c344fdfd1f38b14cabd3e/htdemucs_htd_core_L343980_f16w.onnx",
    sha: "1bd0abd2fa6e84bcf441fcc81e5e3a6049cf1c0f99d3da337c79d7d860b41576",
    size: 90_554_649,
};
const TRACKER:Model=Model{
    name:"beat-this-1337dc6c.onnx",
    url:"https://huggingface.co/musetric/beat-this-onnx/resolve/25308706dda545c0d5950065bb0604ad71bcf1f5/beat_this.onnx",
    sha:"1337dc6c21257ed6b803418efc320df42b5d8eb296ef16648ef60457cd4b9e55",
    size:190_649_026,
};
const BANK:Model=Model{
    name:"mel-1ee975d9.bin",
    url:"https://huggingface.co/musetric/beat-this-onnx/resolve/25308706dda545c0d5950065bb0604ad71bcf1f5/mel-filterbank.bin",
    sha:"1ee975d96f44ccf2c3bfe37825c1c1f0b089f5703c7a12a84b1f0a3bce004533",
    size:262_656,
};
type Filters=Vec<Vec<(usize,f32)>>;
static FILTERS:OnceLock<Filters>=OnceLock::new();
pub(super) fn mel()->Result<&'static Filters>{
    FILTERS.get().ok_or_else(||"Нет частотного банка".into())
}
pub(super) fn beats(spect:Vec<f32>)->Result<(Vec<f32>,Vec<f32>)>{
    let input=Tensor::from_array(([1,1500,128],spect)).map_err(|e|e.to_string())?;
    run(&TRACKER,|s|{
        let outputs=s.run(ort::inputs![&input]).map_err(|e|e.to_string())?;
        let read=|name:&str|->Result<Vec<f32>>{
            let (shape,data)=outputs.get(name).ok_or("Нет выхода Beat This")?.try_extract_tensor::<f32>().map_err(|e|e.to_string())?;
            if shape.as_ref()!=[1,1500] || data.iter().any(|x|!x.is_finite()){return Err("Неверная сетка Beat This".into());}
            Ok(data.to_vec())
        };
        Ok((read("beat")?,read("downbeat")?))
    })
}
const MODELS:[&Model;8]=[&EVENTS,&VOCALS,&BASS,&DRUMS,&OTHER,&HYBRID,&BANK,&TRACKER];

pub(super) fn hybrid(input:Vec<f32>,spectrum:Vec<f32>)->Result<(Vec<f32>,Vec<f32>)>{
    if input.iter().chain(&spectrum).any(|x|!x.is_finite()){return Err("Неверный вход HTDemucs".into());}
    let generation=GENERATION.load(Ordering::Acquire);
    let mix=Tensor::from_array(([1,2,343980],input)).map_err(|e|e.to_string())?;
    let mag=Tensor::from_array(([1,4,2048,336],spectrum)).map_err(|e|e.to_string())?;
    run(&HYBRID,|session|{
        let outputs=session.run(ort::inputs!["mix"=>&mix,"mag"=>&mag]).map_err(|e|e.to_string())?;
        let read=|name:&str,dims:&[i64]|->Result<Vec<f32>>{
            let output=outputs.get(name).ok_or("Нет выхода HTDemucs")?;
            let (shape,data)=output.try_extract_tensor::<f32>().map_err(|e|e.to_string())?;
            if shape.as_ref()!=dims || data.iter().any(|v|!v.is_finite()){return Err(format!("Повреждён выход HTDemucs {name}, {shape:?}, нечисловых значений {}",data.iter().filter(|x|!x.is_finite()).count()));}
            Ok(data.to_vec())
        };
        Ok((read("xt",&[1,4,2,343980])?,read("xs",&[1,4,4,2048,336])?))
    }).inspect_err(|error|unavailable(generation,error))
}

fn verify(bytes: &[u8], model: &Model) -> bool {
    bytes.len() == model.size && format!("{:x}", Sha256::digest(bytes)) == model.sha
}

static UNAVAILABLE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn hybrid_ready()->bool{
    ready() && UNAVAILABLE.load(Ordering::Acquire)!=GENERATION.load(Ordering::Acquire)
}

fn unavailable(generation:u64,error:&str){
    if active(generation).is_ok(){
        UNAVAILABLE.fetch_max(generation,Ordering::AcqRel);
        crate::config::log(format!("HTDemucs, переход на Open-Unmix: {error}"));
        report(generation,"Готово · Open-Unmix".into());
    }
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static READY: AtomicU64 = AtomicU64::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static STATUS: Mutex<String> = Mutex::new(String::new());

pub(crate) fn ready() -> bool { ENABLED.load(Ordering::Acquire) && READY.load(Ordering::Acquire) == GENERATION.load(Ordering::Acquire) }

pub(crate) fn status() -> String { STATUS.lock().unwrap().clone() }

fn active(generation: u64) -> Result<()> {
    if ENABLED.load(Ordering::Acquire) && GENERATION.load(Ordering::Acquire) == generation { Ok(()) }
    else { Err("Загрузка отменена".into()) }
}

fn report(generation: u64, message: String) {
    let mut status = STATUS.lock().unwrap();
    if active(generation).is_ok() { *status = message; }
}

pub(crate) fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Release);
    let generation = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
    READY.store(0, Ordering::Release);
    if !enabled {
        STATUS.lock().unwrap().clear();
        std::thread::spawn(|| {
            let mut sessions = sessions().lock().unwrap();
            if !ENABLED.load(Ordering::Acquire) { sessions.clear(); }
        });
        return;
    }
    report(generation, "Подготовка моделей…".into());
    std::thread::spawn(move || {
        match prepare(generation) {
            Ok(()) if active(generation).is_ok() => {
                READY.store(generation, Ordering::Release);
                if hybrid_ready(){report(generation, "Готово".into());}
            }
            Err(error) if active(generation).is_ok() => {
                let mut loaded = sessions().lock().unwrap();
                if active(generation).is_err() { return; }
                loaded.clear();
                drop(loaded);
                crate::config::log(format!("расширенный автомикс: {error}"));
                report(generation, "Ошибка загрузки · повторите включение".into());
            }
            _ => {}
        }
    });
}

struct Loaded {
    session: Session,
    #[cfg(target_os = "macos")]
    fallback: Option<PathBuf>,
}

impl Loaded {
    fn cpu(session: Session) -> Self {
        Self {
            session,
            #[cfg(target_os = "macos")]
            fallback: None,
        }
    }

    #[cfg(target_os = "macos")]
    fn accelerated(session: Session, path: &std::path::Path) -> Self {
        Self { session, fallback: Some(path.to_path_buf()) }
    }
}

fn sessions() -> &'static Mutex<HashMap<&'static str, Loaded>> {
    static SESSIONS: OnceLock<Mutex<HashMap<&'static str, Loaded>>> = OnceLock::new();
    SESSIONS.get_or_init(Mutex::default)
}

fn path(model: &Model, generation: u64, completed: usize) -> Result<PathBuf> {
    active(generation)?;
    let root = std::env::var_os("MUSIC_MODELS_DIR").map(PathBuf::from)
        .unwrap_or_else(|| crate::config::cache_dir().join("models"));
    let path = root.join(model.name);
    if std::fs::read(&path).is_ok_and(|bytes| verify(&bytes, model)) { return Ok(path); }
    std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    let client = reqwest::blocking::Client::builder().user_agent("music-rust")
        .connect_timeout(Duration::from_secs(10)).timeout(Duration::from_secs(180))
        .build().map_err(|error| error.to_string())?;
    let mut response = client.get(model.url).send().and_then(|response| response.error_for_status()).map_err(|error| error.to_string())?;
    let mut bytes = Vec::with_capacity(model.size);
    let mut chunk = [0; 65536];
    loop {
        active(generation)?;
        let count = response.read(&mut chunk).map_err(|error| error.to_string())?;
        if count == 0 { break; }
        if bytes.len() + count > model.size { return Err("Превышен размер модели".into()); }
        bytes.extend_from_slice(&chunk[..count]);
        let percent = 100 * (completed + bytes.len()) / MODELS.iter().map(|m| m.size).sum::<usize>();
        let mb=MODELS.iter().map(|m| m.size).sum::<usize>().div_ceil(1_000_000);
        report(generation, format!("Загрузка моделей: {percent}% · {mb} МБ"));
    }
    if !verify(&bytes, model) { return Err(format!("Контрольная сумма модели {} не совпала", model.name)); }
    active(generation)?;
    let mut file = tempfile::NamedTempFile::new_in(&root).map_err(|error| error.to_string())?;
    file.write_all(&bytes).and_then(|_| file.as_file().sync_all()).map_err(|error| error.to_string())?;
    file.persist(&path).map_err(|error| error.to_string())?;
    Ok(path)
}

fn cpu_hybrid(path: &std::path::Path) -> Result<Vec<u8>> {
    use onnx_protobuf::{Message, ModelProto, TensorProto, tensor_proto::DataType};
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if !verify(&bytes, &HYBRID) {
        return Err("Неверная модель HTDemucs".into());
    }
    let mut model = ModelProto::parse_from_bytes(&bytes).map_err(|e| e.to_string())?;
    drop(bytes);
    let g = model.graph.as_mut().ok_or("Нет графа HTDemucs")?;
    for (variance, divisor, count) in [
        ("/ReduceMean_2_output_0", "/Div", 4 * 2048 * 336),
        ("/ReduceMean_5_output_0", "/Div_2", 2 * 343980),
    ] {
        let factor = format!("unbiased_{count}");
        let node = g.node.iter_mut().find(|n| n.name == divisor && n.op_type == "Div")
            .ok_or("Нет узла дисперсии HTDemucs")?;
        node.input = vec![variance.into(), factor.clone()];
        node.op_type = "Mul".into();
        let mut scale = TensorProto::new();
        scale.name = factor;
        scale.data_type = DataType::FLOAT as i32;
        scale.float_data.push((f64::from(count) / f64::from(count - 1)) as f32);
        g.initializer.push(scale);
    }
    let mut used: std::collections::HashSet<_> = g.output.iter().map(|t|t.name.as_str()).collect();
    let mut keep = Vec::with_capacity(g.node.len());
    for node in g.node.iter().rev() {
        let live = node.output.iter().any(|out|used.contains(out.as_str()));
        if live {
            used.extend(node.input.iter().map(String::as_str));
        }
        keep.push(live);
    }
    g.node.retain(|_|keep.pop().unwrap());
    model.write_to_bytes().map_err(|e|e.to_string())
}

#[cfg(target_os = "macos")]
fn compiled_model_dir(path: &std::path::Path, model: &Model) -> Option<PathBuf> {
    if model.name != TRACKER.name && model.name != HYBRID.name {
        return None;
    }
    let folder = path.parent()?.join(format!("coreml-{}", ort::MINOR_VERSION)).join(model.sha);
    if folder.to_str().is_none() || std::fs::create_dir_all(&folder).is_err() {
        return None;
    }
    Some(folder)
}

#[cfg(target_os = "macos")]
fn cpu_record(path: &std::path::Path, model: &Model) -> Option<PathBuf> {
    if model.name != VOCALS.name {
        return None;
    }
    Some(path.parent()?.join(format!(
        "umx-native-{}-{}-{}.cpu",
        std::env::consts::ARCH, ort::MINOR_VERSION, model.sha
    )))
}

#[cfg(target_os = "macos")]
fn recent_cpu_win(file: &std::path::Path, now: std::time::SystemTime) -> bool {
    let Ok(meta) = file.symlink_metadata() else { return false };
    meta.is_file()
        && meta.len() == 3
        && meta.modified().ok().and_then(|time| now.duration_since(time).ok())
            .is_some_and(|age| age < Duration::from_secs(7 * 86400))
        && std::fs::read(file).is_ok_and(|bytes| bytes == b"cpu")
}

#[cfg(target_os = "macos")]
fn remember_cpu_win(file: &std::path::Path) -> std::io::Result<()> {
    let mut record = tempfile::NamedTempFile::new_in(file.parent().unwrap())?;
    record.write_all(b"cpu")?;
    record.persist(file)?;
    Ok(())
}

fn load_session(
    environment: &ort::environment::Environment,
    path: &std::path::Path,
    model: &Model,
    generation: u64,
    cpu_only: bool,
) -> Result<Loaded> {
    let build = |accelerate: bool| -> Result<Session> {
        let mut builder = Session::builder(environment)
            .map_err(|e| e.to_string())?
            .with_intra_threads(2)
            .map_err(|e| e.to_string())?
            .with_inter_threads(1)
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        if accelerate {
            let ep = ort::ep::CoreML::default()
                .with_model_format(ort::ep::coreml::ModelFormat::MLProgram)
                .with_compute_units(ort::ep::coreml::ComputeUnits::All);
            let ep = match compiled_model_dir(path, model) {
                Some(folder) => ep.with_model_cache_dir(folder.to_string_lossy()),
                None => ep,
            }.build().error_on_failure();
            builder = builder.with_execution_providers([ep]).map_err(|e| e.to_string())?;
        }
        if !accelerate {
            builder = builder
                .with_auto_device(ort::session::builder::AutoDevicePolicy::PreferCPU)
                .map_err(|e| e.to_string())?;
        }
        if model.name==TRACKER.name && !accelerate{
            let cpu=ort::ep::CPU::default().with_arena_allocator(false).build();
            builder=builder.with_memory_pattern(false).map_err(|e|e.to_string())?
                .with_execution_providers([cpu]).map_err(|e|e.to_string())?;
        }
        if model.name==HYBRID.name && !accelerate{
            use ort::session::builder::GraphOptimizationLevel;
            builder=builder.with_optimization_level(GraphOptimizationLevel::Disable).map_err(|e|e.to_string())?;
            return builder.commit_from_memory(&cpu_hybrid(path)?).map_err(|e|e.to_string());
        }
        builder.commit_from_file(path).map_err(|e| e.to_string())
    };
    #[cfg(all(test, target_os = "macos"))]
    let cpu_only = cpu_only || std::env::var("MUSIC_TEST_CPU_ONLY").as_deref()==Ok("1");
    if cpu_only {
        active(generation)?;
        return build(false).map(Loaded::cpu);
    }
    #[cfg(target_os = "macos")]
    if model.name==HYBRID.name || model.name==TRACKER.name{
        return build(true).map(|s| Loaded::accelerated(s, path)).or_else(|_| build(false).map(Loaded::cpu));
    }
    let session = build(false)?;
    active(generation)?;
    #[cfg(target_os = "macos")]
    let session = {
        static CPU_PREFERRED: AtomicBool = AtomicBool::new(false);
        let mut session = session;
        let record = cpu_record(path, model);
        if record.as_ref().is_some_and(|file| recent_cpu_win(file, std::time::SystemTime::now())) {
            CPU_PREFERRED.store(true, Ordering::Release);
        }
        if model.name != TRACKER.name && model.name != HYBRID.name && model.name != EVENTS.name && !CPU_PREFERRED.load(Ordering::Acquire) {
            if let Ok(mut accelerated) = build(true) {
                let measure = |session: &mut Session| -> Result<(Vec<f32>, Duration)> {
                    let mut data = Vec::new();
                    let mut elapsed = Duration::ZERO;
                    for n in [96, 192, 192] {
                        active(generation)?;
                        let shape = [1, 2, 2049, n];
                        let input: Vec<f32> = (0..shape.iter().product::<usize>())
                            .map(|i| (i % 113) as f32 / 113.0)
                            .collect();
                        let x = Tensor::from_array((shape, input)).map_err(|e| e.to_string())?;
                        let before = std::time::Instant::now();
                        let y = session.run(ort::inputs![x]).map_err(|e| e.to_string())?;
                        if n == 192 {
                            elapsed += before.elapsed();
                        }
                        let (_, v) = y[0].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
                        data.extend_from_slice(v);
                    }
                    Ok((data, elapsed))
                };
                if let (Ok((a, cpu)), Ok((b, device))) = (measure(&mut session), measure(&mut accelerated)) {
                    let error = a.iter().zip(&b).map(|(x, y)| (x - y).powi(2)).sum::<f32>();
                    let power = a.iter().map(|x| x * x).sum::<f32>();
                    #[cfg(test)]
                    println!(
                        "{} CPU {cpu:?}, CoreML {device:?}, relative error {}",
                        model.name,
                        (error / power.max(1e-10)).sqrt()
                    );
                    if a.len() == b.len() && device < cpu && error <= power * 0.0004 {
                        return Ok(Loaded::accelerated(accelerated, path));
                    } else {
                        let slower = !cpu.is_zero() && device > cpu + cpu / 2;
                        let valid = a.len() == b.len() && power.is_finite()
                            && power > 0.0 && error <= power * 0.0004;
                        if let Some(file) = record.as_ref().filter(|_| slower && valid) {
                            let _ = remember_cpu_win(file);
                        }
                        CPU_PREFERRED.store(true, Ordering::Release);
                    }
                }
            }
        }
        session
    };
    Ok(Loaded::cpu(session))
}

fn environment() -> Result<&'static ort::environment::Environment> {
    static ENVIRONMENT: OnceLock<Result<ort::environment::Environment>> = OnceLock::new();
    ENVIRONMENT
        .get_or_init(|| ort::init().build().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

fn prepare(generation: u64) -> Result<()> {
    let environment = environment()?;
    let mut completed = 0;
    for model in MODELS {
        active(generation)?;
        if model.name==BANK.name{
            let file=path(model,generation,completed)?;
            let bytes=std::fs::read(file).map_err(|e|e.to_string())?;
            if !verify(&bytes,model){return Err("Неверный банк частот".into());}
            FILTERS.get_or_init(||bytes.as_chunks::<512>().0.iter().map(|row|{
                row.as_chunks::<4>().0.iter().enumerate().filter_map(|(i,b)|{
                    let w=f32::from_le_bytes(*b);
                    (w>0.0).then_some((i,w))
                }).collect()
            }).collect());
        }else if !sessions().lock().unwrap().contains_key(model.name) {
            #[cfg(test)]
            let started = std::time::Instant::now();
            let load=path(model,generation,completed).and_then(|path|{
                report(generation,"Подготовка моделей…".into());
                load_session(environment,&path,model,generation,model.name == TRACKER.name)
            });
            #[cfg(test)]
            println!("session {} {:?}", model.name, started.elapsed());
            let session=match load{
                Ok(s)=>s,
                Err(error) if model.name==HYBRID.name=>{
                    unavailable(generation,&error);
                    continue;
                }
                Err(error)=>return Err(error),
            };
            let mut sessions = sessions().lock().map_err(|e| e.to_string())?;
            active(generation)?;
            sessions.insert(model.name, session);
        }
        completed += model.size;
    }
    active(generation)
}

fn run<T>(model: &'static Model, mut operation: impl FnMut(&mut Session) -> Result<T>) -> Result<T> {
    let generation = GENERATION.load(Ordering::Acquire);
    if !ready() { return Err("Расширенный автомикс не готов".into()); }
    let mut sessions = sessions().lock().map_err(|error| error.to_string())?;
    active(generation)?;
    let loaded = sessions.get_mut(model.name).ok_or("Модель не загружена")?;
    let result = operation(&mut loaded.session);
    #[cfg(target_os = "macos")]
    if let Err(error) = &result {
        if let Some(path) = loaded.fallback.take() {
            active(generation)?;
            crate::config::log(format!("{} CoreML: {error}. Повтор на CPU", model.name));
            sessions.remove(model.name);
            if !std::fs::read(&path).is_ok_and(|bytes| verify(&bytes, model)) {
                return Err(format!("Неверная модель {}", model.name));
            }
            let mut cpu = load_session(environment()?, &path, model, generation, true)?;
            active(generation)?;
            let retry = operation(&mut cpu.session);
            active(generation)?;
            sessions.insert(model.name, cpu);
            return retry;
        }
    }
    result
}

#[derive(Clone, Debug, Default)]
pub(super) struct Tags {
    pub voice: f32,
    pub drums: f32,
    pub moods: [f32; 6],
    pub genre: [f32; 31],
    pub embedding: Vec<f32>,
}

pub(super) fn events(mono: &[f32]) -> Result<Vec<Tags>> {
    run(&EVENTS, |session| {
        let tensor = Tensor::from_array(([mono.len()], mono.to_vec())).map_err(|error| error.to_string())?;
        let outputs = session.run(ort::inputs![tensor]).map_err(|error| error.to_string())?;
        let embeddings = outputs.iter().find_map(|(_,o)| {
            let (shape, data) = o.try_extract_tensor::<f32>().ok()?;
            (shape.last() == Some(&1024) && data.iter().all(|v| v.is_finite())).then(|| data.to_vec())
        });
        for (_, output) in outputs.iter() {
            let Ok((shape, data)) = output.try_extract_tensor::<f32>() else { continue };
            if shape.last() != Some(&521) { continue; }
            if data.iter().any(|value| !value.is_finite() || !(0.0..=1.0001).contains(value)) {
                return Err("Модель вернула некорректные вероятности".into());
            }
            return Ok(data.as_chunks::<521>().0.iter().enumerate().map(|(index,row)| Tags {
                embedding: embeddings.as_ref().and_then(|v| v.get(index*1024..(index+1)*1024))
                    .map_or_else(|| row[132..277].iter().map(|x| x.sqrt()).collect(), |x| x.to_vec()),
                voice: [0, 24, 25, 26, 27, 28, 29, 30, 31, 249].iter().map(|&i| row[i]).fold(0.0_f32, f32::max),
                drums: (156..=173).map(|i| row[i]).fold(0.0_f32, f32::max),
                moods: std::array::from_fn(|i| row[271 + i]),
                genre: std::array::from_fn(|i| row[211 + i]),
            }).collect());
        }
        Err("У модели нет выхода на 521 класс".into())
    })
}

pub(super) fn sources(magnitude: &[f32], frames: usize, active: &impl Fn() -> bool) -> Result<[Vec<f32>;4]> {
    let extract = |model| {
        if !active() { return Err("Подготовка сведения отменена".into()); }
        estimate(model,magnitude.to_vec(),frames)
    };
    Ok([extract(&VOCALS)?,extract(&BASS)?,extract(&OTHER)?,extract(&DRUMS)?])
}

fn estimate(model: &'static Model, magnitude: Vec<f32>, frames: usize) -> Result<Vec<f32>> {
    if magnitude.len() != 2 * 2049 * frames { return Err("Неверный размер спектрограммы".into()); }
    let tensor = Tensor::from_array(([1, 2, 2049, frames], magnitude)).map_err(|error| error.to_string())?;
    run(model, |session| {
        let outputs = session.run(ort::inputs![&tensor]).map_err(|error| error.to_string())?;
        let (shape, data) = outputs[0].try_extract_tensor::<f32>().map_err(|error| error.to_string())?;
        if shape.as_ref() != [1, 2, 2049, frames as i64] || data.iter().any(|value| !value.is_finite()) {
            return Err("Неверный выход модели разделения".into());
        }
        Ok(data.to_vec())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "runs the production Studio pipeline twice with local weights"]
    fn local_studio_memory_check() {
        set_enabled(true);
        let started = std::time::Instant::now();
        while !ready() && started.elapsed() < Duration::from_secs(180) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ready() && hybrid_ready(), "{}", status());
        assert!(sessions().lock().unwrap()[TRACKER.name].fallback.is_none());
        for pass in 1..=2 {
            let start = std::time::Instant::now();
            let rendered = super::super::advanced::model_playback_check();
            assert!(!rendered.is_empty());
            drop(rendered);
            println!("Studio pass {pass} finished in {:?}", start.elapsed());
            std::thread::sleep(Duration::from_secs(3));
        }
        set_enabled(false);
        let unloading = std::time::Instant::now();
        while !sessions().lock().unwrap().is_empty() {
            assert!(unloading.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("Studio unloaded in {:?}", unloading.elapsed());
        std::thread::sleep(Duration::from_secs(3));
    }

    #[test]
    #[ignore = "downloads and runs the local models"]
    fn local_models_load_with_verified_weights_and_dynamic_audio_lengths() {
        set_enabled(true);
        let started = std::time::Instant::now();
        while !ready() && started.elapsed() < Duration::from_secs(180) { std::thread::sleep(Duration::from_millis(20)); }
        assert!(ready(), "{}", status());
        assert!(hybrid_ready(),"{}",status());
        let pcm:Vec<_>=(0..44100*2).map(|i|0.1*((i/2) as f32*0.065).sin()).collect();
        let layers=super::super::spectral::stems(&pcm,44100,2,&||true,None).unwrap();
        assert!(hybrid_ready(),"{}",status());
        assert_eq!(layers.voice.len(),pcm.len());
        assert!(layers.bass.iter().chain(&layers.other).chain(&layers.voice).all(|x|x.is_finite()));
        let mixed=super::super::advanced::model_playback_check();
        assert!(!mixed.is_empty());
        #[cfg(target_os = "macos")]
        {
            let accelerated = sessions().lock().unwrap()[TRACKER.name].fallback.is_some();
            assert!(!accelerated);
            let generation=GENERATION.load(Ordering::Acquire);
            let file=path(&TRACKER,generation,0).unwrap();
            let candidate=load_session(environment().unwrap(),&file,&TRACKER,generation,false).unwrap();
            let accelerated=candidate.fallback.is_some();
            if accelerated { sessions().lock().unwrap().insert(TRACKER.name,candidate); }
            if accelerated {
                let reference=super::super::advanced::model_playback_check();
                assert_eq!(mixed.len(),reference.len());
                let (energy,delta)=mixed.iter().zip(&reference).fold((0.0f64,0.0f64),|(sum,d),(&x,&y)|{
                    (sum+f64::from(y).powi(2),d+f64::from(x-y).powi(2))
                });
                println!("Studio A/B {} samples, relative RMS {:.9}",mixed.len(),(delta/energy).sqrt());
                assert!(energy>0.0 && delta<energy*1e-6);
                let mut attempts = 0;
                let signal = Tensor::from_array(([1, 1500, 128], vec![0.0_f32; 1500 * 128])).unwrap();
                let result = run(&TRACKER, |session| {
                    attempts += 1;
                    if attempts == 1 {
                        return Err("test device failure".into());
                    }
                    let out = session.run(ort::inputs![&signal]).map_err(|e| e.to_string())?;
                    let (_, beats) = out["beat"].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
                    Ok(beats.to_vec())
                }).unwrap();
                assert_eq!(attempts, 2);
                assert_eq!(result.len(), 1500);
                assert!(result.iter().all(|v| v.is_finite()));
                assert!(sessions().lock().unwrap()[TRACKER.name].fallback.is_none());
                let (repeated, _) = beats(vec![0.0; 1500 * 128]).unwrap();
                assert!(result.iter().zip(repeated).all(|(a, b)| (a - b).abs() < 1e-4));
                let mut failed = 0;
                assert!(run::<()>(&TRACKER, |_| {
                    failed += 1;
                    Err("test CPU failure".into())
                }).is_err());
                assert_eq!(failed, 1);
                println!("Beat This CPU retry and next window verified");
            }
        }
        assert_eq!(mel().unwrap().len(),513);
        assert!(super::super::beats::Beats::analyse(&pcm).is_ok());
        let tags = events(&vec![0.0; 48_000]).unwrap();
        assert!(!tags.is_empty() && tags.iter().all(|tag| tag.voice.is_finite()));
        println!("event representation size {}", tags[0].embedding.len());
        assert!(tags.iter().all(|t| t.embedding.len()==1024));
        for frames in [12, 24] {
            for output in sources(&vec![0.0; 2 * 2049 * frames], frames,&|| true).unwrap() { assert_eq!(output.len(), 2 * 2049 * frames); }
        }
        set_enabled(false);
        assert!(!ready() && events(&[0.0;1600]).is_err());
        set_enabled(true);
        let started = std::time::Instant::now();
        while !ready() && started.elapsed()<Duration::from_secs(180) { std::thread::sleep(Duration::from_millis(20)); }
        assert!(ready(), "{}", status());
        println!("YAMNet: {} windows; UMX-HQ: dynamic 12/24 frames; disable/re-enable verified", tags.len());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn calibration_is_bound_to_weights_and_expires() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(VOCALS.name);
        let file = cpu_record(&path, &VOCALS).unwrap();
        let other = Model { sha: "different", ..VOCALS };
        assert_ne!(file, cpu_record(&path, &other).unwrap());
        assert!(cpu_record(&path, &TRACKER).is_none());
        assert!(cpu_record(&path, &HYBRID).is_none());
        assert!(!recent_cpu_win(&file, std::time::SystemTime::now()));
        remember_cpu_win(&file).unwrap();
        let t = file.metadata().unwrap().modified().unwrap();
        assert!(recent_cpu_win(&file, t));
        assert!(!recent_cpu_win(&file, t - Duration::from_secs(1)));
        assert!(!recent_cpu_win(&file, t + Duration::from_secs(7 * 86400)));
        std::fs::write(&file, "bad").unwrap();
        assert!(!recent_cpu_win(&file, std::time::SystemTime::now()));
        remember_cpu_win(&file).unwrap();
        assert!(recent_cpu_win(&file, std::time::SystemTime::now()));
    }

    #[test]
    fn ordinary_mode_never_initializes_or_downloads_models() {
        assert!(!ready());
        assert!(sessions().lock().unwrap().is_empty());
        assert!(events(&[0.0; 1600]).is_err());
        assert!(sessions().lock().unwrap().is_empty());
        assert!(status().is_empty());
    }

    #[test]
    fn model_integrity_checks_reject_wrong_size_and_changed_bytes() {
        let test = Model { name: "test", url: "", sha: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", size: 3 };
        assert!(verify(b"abc", &test));
        assert!(!verify(b"ab", &test));
        assert!(!verify(b"abd", &test));
    }
}
