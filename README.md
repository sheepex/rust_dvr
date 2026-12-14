# RustDVR

Aplicativo desktop em Rust para cadastrar DVRs, NVRs e câmeras e visualizar vídeo ao vivo por RTSP. Oferece modelos de URL para Intelbras e Hikvision e acesso ONVIF para dispositivos compatíveis. Não usa SDK proprietário.

## Requisitos

- Rust e Cargo.
- No Linux, as bibliotecas de desenvolvimento necessárias à janela gráfica, como X11/Wayland e OpenGL, conforme a distribuição.
- DVR/NVR acessível pela rede, com RTSP habilitado e usuário autorizado. A porta RTSP costuma ser 554, mas pode ser diferente.

O projeto utiliza `eframe` para a interface, `retina` para RTSP e as bibliotecas Rust `rust_h264` e `rust_h265` para decodificação, sem FFmpeg instalado. A intenção é suportar Linux, Windows e macOS; a compilação e o funcionamento ainda precisam ser verificados em cada plataforma. A migração de cadastros antigos usa o gerenciador de credenciais do sistema para recuperar as senhas já salvas.

## Executar

```sh
cargo run --release
```

### Instalação e atualização

Na primeira execução no Linux ou no Windows, escolha **Instalar** ou **Apenas executar**. A instalação usa a conta atual e pode ser feita mais tarde pelo menu **Sobre**. Esse menu também permite recriar os atalhos.

| Sistema | Pasta padrão | Atalhos |
| --- | --- | --- |
| Linux | `~/.local/share/rustdvr` ou `$XDG_DATA_HOME/rustdvr` | Menu de aplicativos, com o arquivo `.desktop` e o ícone em pastas XDG |
| Windows | `%LOCALAPPDATA%\RustDVR` | Área de Trabalho e Programas no menu Iniciar |

O `configs.json` fica na mesma pasta do executável no Linux e no Windows. Ao abrir uma versão nova pela primeira vez, o aplicativo pode copiar configurações da pasta usada pelas versões anteriores. Ao instalar a partir da versão portátil, o programa também copia as configurações locais se a pasta de instalação ainda não tiver as suas. Os arquivos anteriores são preservados. Na execução portátil, extraia o aplicativo em uma pasta gravável para salvar configurações e aplicar atualizações.

Ao abrir o aplicativo no Linux ou no Windows x86_64, ele consulta a release estável mais recente do GitHub em segundo plano. Se houver uma versão nova, escolha **Baixar atualização**. Depois de verificar o download, o RustDVR pergunta se pode fechar e reabrir. **Mais tarde** mantém a versão atual aberta, e **Sobre → Concluir atualização** volta a oferecer o reinício enquanto o programa estiver aberto.

Na aba **Equipamentos**, aberta pelo menu, clique em **Adicionar**, preencha os dados, inclusive a senha, e salve. Na aba **Visualização ao vivo**, aberta por padrão, escolha no fim da lateral esquerda uma grade de 4, 9, 16 ou 25 quadros. Selecione um quadro, expanda o equipamento e dê um duplo clique na câmera. A seleção avança ao próximo quadro, permitindo abrir outras câmeras com duplo clique; após o último, retorna ao primeiro. Dê um duplo clique no quadro para ampliá-lo e outro para retornar à grade anterior sem desconectar os demais. Abrir uma câmera em um quadro ocupado substitui sua transmissão. Ao reduzir a grade, as câmeras dos quadros que deixam de ser exibidos são desconectadas. Para desconectar um quadro, clique nele com o botão direito e escolha **Desconectar**; na lista, a mesma opção fecha todas as exibições daquela câmera. A senha salva é carregada automaticamente. Para alterar os dados ou a senha, clique em **Editar** na lista de equipamentos.

Para um dispositivo **ONVIF**, cadastre o IP, escolha ONVIF na marca e informe o usuário e a senha de acesso local do dispositivo. A porta HTTP cadastrada, normalmente 80, é usada para ONVIF; o dispositivo informa o endereço e a porta RTSP. O aplicativo usa o primeiro perfil ONVIF para vídeo ao vivo, sem alternância automática de qualidade; não faz descoberta de múltiplas câmeras ou canais ONVIF. A reprodução ONVIF é experimental e requer que o dispositivo ofereça uma única gravação através dos serviços de gravação e reprodução. Os horários informados na reprodução são locais ao computador e convertidos em UTC. Alguns dispositivos não confirmam o horário solicitado, portanto confira as imagens. A compatibilidade depende dos recursos, autenticação, codec e configuração do dispositivo. ONVIF e RTSP precisam estar disponíveis; a porta 8000 de gerenciamento não é necessariamente a porta HTTP ONVIF ou RTSP. Exportação ONVIF ainda não está implementada. Cadastros anteriores com a marca EZVIZ são reconhecidos como ONVIF. Senhas de vídeo anteriormente salvas são preservadas no arquivo, mas não são usadas.

Para mudar a ordem dos equipamentos, use **↑** e **↓** na coluna **Ordem** da aba **Equipamentos**. A ordem é salva a cada mudança e vale também para as listas do ao vivo e da reprodução, sem interromper os quadros abertos.

Na coluna **Ativo**, desmarque um equipamento para desconectar suas câmeras e ocultá-lo nas listas de visualização e reprodução. O aplicativo não verifica nem inicia conexões com equipamentos desativados. O cadastro e as senhas são preservados; marque novamente para reativar. Aguarde verificações em andamento e exportações terminarem antes de desativar.

A qualidade é automática: na grade de 4 quadros usa-se o fluxo principal; nas grades de 9, 16 e 25, o secundário para economizar rede e processamento. Ao ampliar um quadro, ele passa ao fluxo principal; os demais continuam no fluxo correspondente à grade. Ao restaurar ou mudar a grade, as transmissões necessárias são reconectadas, o que pode causar uma breve interrupção. A resolução efetiva depende do DVR. Fluxos H.264 e H.265 são suportados, sujeitos às limitações dos decodificadores.

Na visualização ao vivo, clique com o botão direito em um quadro com câmera Intelbras ou Hikvision e abra **Qualidade da imagem** para escolher **Automática**, **Alta (fluxo principal)** ou **Baixa (fluxo secundário)**. O ajuste manual vale apenas para aquele quadro, mesmo ao mudar a grade ou ampliar. Ao desconectar ou abrir outra câmera no quadro, o modo volta para **Automática**.

Na visualização ao vivo, após uma queda ou interrupção de vídeo, o quadro informa que está reconectando e tenta novamente com intervalos crescentes de 2 a 60 segundos. Desconectar o quadro interrompe as tentativas. Rejeições explícitas de credenciais ou permissões e formatos incompatíveis não são repetidos automaticamente. A reprodução de gravações não reinicia automaticamente.

Na visualização ao vivo e na reprodução, **Preencher quadro** é aplicado ao abrir ou trocar a câmera e ao redimensionar a janela. Para ajustar uma imagem, clique com o botão direito no quadro e abra **Redimensionar imagem**. É possível alterar largura e altura independentemente ou restaurar a proporção original. Valores maiores podem cortar as bordas. O ajuste é apenas visual: não modifica a câmera nem o arquivo exportado.

No menu de contexto de um quadro ou de uma câmera, **Fechar todas as câmeras** desconecta todas as transmissões abertas.

Na aba **Reprodução**, escolha no fim da lateral esquerda uma grade de **4, 9, 16 ou 25 quadros**. Clique no quadro inicial e escolha as câmeras na lateral: a seleção avança a cada câmera e volta ao primeiro quadro depois do último. Informe um único intervalo na **hora local do computador**, no formato `AAAA-MM-DD HH:MM:SS`, e clique em **Reproduzir em grupo**. Os intervalos são convertidos para o protocolo de cada equipamento. Em Equipamentos, o campo opcional **Fuso do equipamento (UTC)** aceita um deslocamento fixo como `-03:00`; vazio significa usar o fuso do computador. Esse fuso é usado para a hora local de reprodução Intelbras, enquanto Hikvision e ONVIF recebem UTC. Um deslocamento fixo não acompanha mudanças de horário de verão. O relógio e o fuso configurados no dispositivo devem estar corretos; o aplicativo não os altera.

Dê um duplo clique em um quadro para ampliá-lo e outro para voltar à grade, sem interromper as demais câmeras. A seleção automática do próximo quadro não se aplica quando um quadro está ampliado. Ao reduzir a grade, os quadros ocultos param, mas suas seleções são preservadas. Para incluí-los novamente, volte a uma grade maior e clique em **Reproduzir em grupo**. Grades maiores podem exigir mais processamento e memória.

Ao abrir a aba **Reprodução**, o intervalo é preenchido de hoje às **07:30** até a hora da abertura, usando o relógio do computador. Antes das 07:30, o início padrão é 00:00 (ou o último segundo do dia anterior se a aba abrir exatamente à meia-noite). Os campos permanecem na hora local ao trocar os dispositivos.

Para editar a data ou a hora, digite os 14 números em sequência; os separadores são inseridos automaticamente. Por exemplo, `20241116153000` aparece como `2024-11-16 15:30:00`.

A **Linha do tempo do grupo** controla todos os quadros. Ao arrastar a bolinha, um balão acima da barra mostra a data e a hora de destino. Solte para retomar as câmeras nesse horário. Os quadros seguem um relógio compartilhado e aceitam até 10 segundos de atraso no tempo da gravação. Se uma imagem parar de atualizar ou ficar fora desse limite, a última imagem permanece visível com um aviso em amarelo. A sincronia é aproximada: alguns DVRs pulam lacunas sem informar o horário real. A barra não consulta a existência de gravações nem marca trechos gravados.

Em **Menu → Configuração**, o **Buffer de reprodução por câmera** pode ser ajustado de 1 a 30 segundos (padrão: 7). A alteração vale ao iniciar, saltar na barra ou mudar a velocidade. O **Limite de cache em disco por câmera** tem padrão de 500 MB. O cache guarda os trechos recebidos em 1× sem recomprimir e os reutiliza ao mover a barra, inclusive em outras velocidades. Se faltar um trecho, o RustDVR consulta o DVR apenas para aquela parte, com possível sobreposição por causa dos quadros-chave. Ao atingir ou reduzir o limite, os trechos já guardados continuam disponíveis. O cache é temporário e é descartado ao remover a câmera ou fechar o aplicativo.

Em **Menu → Configuração**, **Usar aceleração de hardware na reprodução** vem marcado no Linux e no Windows. A opção vale ao iniciar ou reabrir a reprodução (inclusive ao saltar na barra) e se aplica às gravações do DVR e do cache. O RustDVR tenta decodificar H.264 e H.265 na GPU e usa a CPU se o codec, o perfil, a GPU ou o driver não for compatível. Desmarque e salve para forçar CPU.

A aceleração usa bibliotecas GStreamer 1.x carregadas dentro do RustDVR. No Linux, precisa dos plug-ins Base e Bad do GStreamer (VA-API e parsers de vídeo) e de um driver VA-API compatível. No Windows x86_64, precisa do [runtime GStreamer MSVC de 64 bits](https://gstreamer.freedesktop.org/download/) com os plug-ins Base e Bad (Direct3D 11 e parsers de vídeo). Use a pasta padrão do instalador ou configure `GSTREAMER_1_0_ROOT_MSVC_X86_64` com a pasta escolhida. O runtime é opcional para a reprodução por CPU.

Em **Menu → Configuração → Exportar configurações…**, salve uma cópia de `configs.json` com o cadastro, a ordem, o cache e as senhas. Na outra máquina, use **Importar configurações…** e confirme a substituição. A importação fecha os quadros abertos e guarda uma cópia do arquivo anterior. O programa migra automaticamente o cadastro de `equipamentos.json` e as senhas do gerenciador de credenciais, sem apagar o arquivo antigo.

Na lateral esquerda, **Velocidade** oferece 0,25×, 0,5×, 1×, 2× e 4×. A mudança retoma o grupo no horário atual da barra. Nos trechos que precisam vir do DVR, as velocidades alternativas dependem do suporte do equipamento. A velocidade do grupo não afeta a exportação.

Para salvar, coloque as câmeras na grade de **Reprodução**, informe o intervalo, clique em **Exportar intervalo…** e escolha a pasta de destino. A tela de progresso mostra uma câmera por vez. Cada MP4 inclui o nome do DVR, o número da câmera e as datas e horas de início e fim. Arquivos existentes são preservados. O limite padrão é de **60 minutos por câmera**, ajustável em **Menu → Configuração**.

A exportação baixa uma câmera por vez para um cache temporário próprio, sem aplicar o limite de espaço da reprodução. Se a transferência falhar ou houver lacunas detectáveis, tenta completar o que faltou antes de finalizar. Arquivos salvos com lacunas são identificados como parciais. Alguns DVRs pulam lacunas sem informar o horário real, portanto o arquivo não comprova que o DVR gravou todo o período. O MP4 guarda o vídeo H.264 ou H.265 sem recomprimir e sem áudio; a reprodução de H.265 depende do suporte do aparelho. Mantenha o RustDVR aberto até o resultado final.

A porta cadastrada é a **porta RTSP**, normalmente 554; a porta 37777 de serviço de alguns Intelbras não é a porta RTSP. Consulte a configuração do equipamento para confirmar. Os diagnósticos são aproximados e não substituem o teste com o equipamento.

Os modelos usados para o canal 1 são `/cam/realmonitor?channel=1&subtype=0` (principal) ou `subtype=1` (secundário) para Intelbras, e `/Streaming/Channels/101` (principal) ou `/Streaming/Channels/102` (secundário) para Hikvision. Os caminhos e a disponibilidade variam conforme o modelo e a configuração.

Na visualização ao vivo Hikvision H.265, o aplicativo pode decifrar o formato de criptografia de fluxo testado quando o código de verificação é igual à senha de acesso salva. O mesmo tratamento é usado na reprodução H.265, mas ainda não foi validado com gravações. Códigos distintos ainda não podem ser cadastrados separadamente; outros formatos de criptografia e H.264 criptografado não foram implementados. A compatibilidade pode variar entre modelos.

Ao iniciar, o aplicativo verifica os equipamentos em segundo plano e tenta consultar canais e nomes por HTTP, usando a porta HTTP cadastrada (padrão 80) e autenticação Digest. Verde indica conexão aceita, vermelho indica falha, e cinza indica verificação em andamento ou resultado inconclusivo; passe o mouse sobre o nome para detalhes. Quando a consulta de nomes não é suportada, mantém-se a quantidade manual. A lista consultada pode incluir canais configurados sem câmera conectada; ela não confirma o estado individual de cada câmera. Use **Verificar novamente** na aba Equipamentos para atualizar. Não é enviado Basic por HTTP sem proteção.

## Privacidade e limitações

- O `configs.json` e os backups incluem as senhas **sem criptografia**. No Linux, os arquivos criados pelo RustDVR têm permissão `0600`; mantenha as cópias em local privado e não as compartilhe.
- RTSP normalmente não criptografa vídeo nem credenciais. Prefira rede local confiável ou VPN; não exponha o DVR diretamente à internet.
- Cada grade permite até 25 transmissões simultâneas, sujeitas ao desempenho do computador, da rede e do equipamento. Não há áudio. A descoberta de canais depende do equipamento; quando indisponível, usa-se a quantidade manual.
- A ausência de imagem pode ser causada por caminho RTSP incompatível, rede, autenticação, codec ou RTSP desativado. Alguns perfis e recursos de H.264/H.265 podem ser incompatíveis. O decodificador H.265 documenta suporte aos perfis Main e Main 10, mas não a todos os formatos e extensões, como 4:2:2 e screen content coding.

## Testes

```sh
cargo test
```

## Releases para Linux e Windows

O GitHub Actions testa e compila o aplicativo em Linux e Windows ao abrir um pull request ou enviar alterações para `main`. O menu **Sobre** mostra a versão de `Cargo.toml`. Para publicar uma nova versão, atualize `Cargo.toml` e `Cargo.lock`, faça o commit e envie a tag correspondente. Por exemplo, para a versão `0.2.0`:

```sh
git tag -a v0.2.0 -m "Release v0.2.0"
git push --atomic origin main refs/tags/v0.2.0
```

Quando os dois builds terminarem, a release aparecerá na página **Releases** do GitHub com um `.tar.gz` para Linux x86_64 e um `.zip` para Windows x86_64. O pacote Linux inclui o executável, o ícone e o atalho e depende das bibliotecas gráficas instaladas pela distribuição. O workflow também publica os executáveis usados pelo atualizador, com nomes iniciados por `rustdvr-update-`. O aplicativo só aplica um download cujo tamanho e SHA-256 correspondam aos informados pelo GitHub.

## Licença

O código do RustDVR é distribuído sob a GNU General Public License, versão 3 (GPL-3.0-only). Consulte o arquivo [LICENSE](LICENSE). As dependências e o código de terceiros mantêm suas próprias licenças.
